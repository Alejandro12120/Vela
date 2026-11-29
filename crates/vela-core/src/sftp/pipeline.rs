//! Large SFTP transfers with a sliding window of requests.
//!
//! One request per round trip leaves a fast link idle, so these routines keep
//! several requests in flight at all times. Every request is a future owned by
//! the transfer itself, so dropping the transfer cancels all of them at once
//! and no task outlives the call. Requests are started in file order and their
//! results are consumed in the same order, so the destination is always written
//! front to back. Local disk I/O overlaps the window: the runtime buffers
//! writes and reads on its blocking pool, and the responses to requests that
//! are already in flight accumulate in their own buffers meanwhile.

use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    io,
    pin::Pin,
    sync::atomic::AtomicBool,
    task::{Context, Poll, Waker},
};

use bytes::BytesMut;
use openssh_sftp_client::file::File;
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

use super::check_cancel;
use crate::Error;

/// Largest data request asked of the server. The negotiated limit
/// (`limits@openssh.com`, 255 KiB on OpenSSH) is used when it is lower. The
/// crate hides the limit, so the first request of each transfer reveals it.
const REQUEST_LIMIT: u32 = 256 * 1024;
/// Data held by requests in flight, which bounds the memory of a transfer.
pub(super) const WINDOW_BYTES: u64 = 8 * 1024 * 1024;
const WINDOW_MIN_REQUESTS: usize = 4;
const WINDOW_MAX_REQUESTS: usize = 64;

fn depth(chunk: u32, window_bytes: u64) -> usize {
    ((window_bytes / u64::from(chunk.max(1))) as usize)
        .clamp(WINDOW_MIN_REQUESTS, WINDOW_MAX_REQUESTS)
}

fn empty_packet() -> Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "SFTP server returned an empty data packet",
    )
    .into()
}

enum Slot<'a, T> {
    Running(Pin<Box<dyn Future<Output = T> + Send + 'a>>),
    Done(T),
}

/// Futures that run concurrently and complete in the order they were started.
struct Ordered<'a, T> {
    slots: VecDeque<Slot<'a, T>>,
}

impl<'a, T> Ordered<'a, T> {
    fn new() -> Self {
        Self {
            slots: VecDeque::new(),
        }
    }

    fn len(&self) -> usize {
        self.slots.len()
    }

    /// Start a future now so its request is queued before the next wait.
    fn push(&mut self, future: impl Future<Output = T> + Send + 'a) {
        let mut future = Box::pin(future);
        // The waker is replaced by the first `next`, which polls every slot
        // before it sleeps.
        let slot = match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => Slot::Done(value),
            Poll::Pending => Slot::Running(future),
        };
        self.slots.push_back(slot);
    }

    /// The result of the oldest future, or `None` when none is left.
    async fn next(&mut self) -> Option<T> {
        poll_fn(|cx| {
            if self.slots.is_empty() {
                return Poll::Ready(None);
            }
            for slot in &mut self.slots {
                if let Slot::Running(future) = slot
                    && let Poll::Ready(value) = future.as_mut().poll(cx)
                {
                    *slot = Slot::Done(value);
                }
            }
            if matches!(self.slots.front(), Some(Slot::Done(_)))
                && let Some(Slot::Done(value)) = self.slots.pop_front()
            {
                return Poll::Ready(Some(value));
            }
            Poll::Pending
        })
        .await
    }
}

/// The data of one range of the source, in the order the server sent it.
struct Block {
    parts: Vec<BytesMut>,
    /// The server reported the end of the file inside this range.
    eof: bool,
}

impl Block {
    fn len(&self) -> u64 {
        self.parts.iter().map(|part| part.len() as u64).sum()
    }
}

/// Read `len` bytes at `offset`. A server may answer with less than it was
/// asked and the client advances by the requested length, so the remainder is
/// requested again at the position actually reached.
async fn read_block(
    mut file: File,
    offset: u64,
    len: u32,
    buffer: BytesMut,
    cancel: &AtomicBool,
) -> Result<Block, Error> {
    file.seek(io::SeekFrom::Start(offset)).await?;
    let mut parts = Vec::new();
    let mut buffer = Some(buffer);
    let mut got = 0u64;
    while got < u64::from(len) {
        check_cancel(cancel)?;
        let wanted = (u64::from(len) - got) as u32;
        let Some(chunk) = file.read(wanted, buffer.take().unwrap_or_default()).await? else {
            return Ok(Block { parts, eof: true });
        };
        if chunk.is_empty() {
            return Err(empty_packet());
        }
        got += chunk.len() as u64;
        parts.push(chunk);
        if file.offset() != offset + got {
            file.seek(io::SeekFrom::Start(offset + got)).await?;
        }
    }
    Ok(Block { parts, eof: false })
}

/// A window of reads over the remainder of a file from its current offset.
struct Reader<'a> {
    source: &'a File,
    cancel: &'a AtomicBool,
    base: u64,
    /// Bytes past `base` that may be requested.
    end: u64,
    next: u64,
    chunk: u32,
    depth: usize,
    window: Ordered<'a, Result<Block, Error>>,
    free: Vec<BytesMut>,
}

impl<'a> Reader<'a> {
    /// Issue a single request first: the offset it advances by is the largest
    /// request the server accepts. Its data comes back as the first block.
    async fn start(
        source: &'a File,
        cancel: &'a AtomicBool,
        end: u64,
        window_bytes: u64,
    ) -> Result<(Self, Block), Error> {
        let mut probe = source.clone();
        let base = probe.offset();
        let wanted = u64::from(REQUEST_LIMIT).min(end) as u32;
        let first = probe.read(wanted, BytesMut::new()).await?;
        let chunk = (probe.offset() - base) as u32;
        drop(probe);
        let (parts, eof) = match first {
            Some(data) if data.is_empty() => return Err(empty_packet()),
            Some(data) => (vec![data], false),
            None => (Vec::new(), true),
        };
        let first = Block { parts, eof };
        let reader = Self {
            source,
            cancel,
            base,
            // Nothing follows the end of the file.
            end: if eof { 0 } else { end },
            next: first.len(),
            chunk,
            depth: depth(chunk, window_bytes),
            window: Ordered::new(),
            free: Vec::new(),
        };
        Ok((reader, first))
    }

    /// Start requests until the window is full.
    fn refill(&mut self) {
        while self.window.len() < self.depth && self.next < self.end {
            let len = (self.end - self.next).min(u64::from(self.chunk)) as u32;
            let buffer = self.free.pop().unwrap_or_default();
            let file = self.source.clone();
            let offset = self.base + self.next;
            self.window
                .push(read_block(file, offset, len, buffer, self.cancel));
            self.next += u64::from(len);
        }
    }

    async fn next_block(&mut self) -> Option<Result<Block, Error>> {
        self.window.next().await
    }

    fn recycle(&mut self, mut part: BytesMut) {
        part.clear();
        if self.free.len() < self.depth {
            self.free.push(part);
        }
    }
}

/// Download into a local file, in order and with at most `budget.1 - budget.0`
/// bytes. One more byte is requested to tell the end of the file from a file
/// that is too large.
pub(crate) async fn read_staged(
    source: File,
    destination: &mut fs::File,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
    budget: Option<(u64, u64)>,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let end = budget.map_or(u64::MAX, |(start, limit)| {
        limit.saturating_sub(start).saturating_add(1)
    });
    let (mut reader, first) = Reader::start(&source, cancel, end, WINDOW_BYTES).await?;
    let mut pending = Some(first);
    let mut done = 0u64;
    loop {
        check_cancel(cancel)?;
        reader.refill();
        let block = match pending.take() {
            Some(block) => block,
            None => match reader.next_block().await {
                Some(block) => block?,
                None => break,
            },
        };
        // Replace the request just consumed before waiting on the disk.
        reader.refill();
        let len = block.len();
        let allowed = budget.map_or(len, |(start, limit)| {
            limit.saturating_sub(start.saturating_add(done)).min(len)
        });
        let mut remaining = allowed as usize;
        for part in block.parts {
            let take = remaining.min(part.len());
            if take != 0 {
                destination.write_all(&part[..take]).await?;
                remaining -= take;
            }
            reader.recycle(part);
        }
        if allowed != 0 {
            done += allowed;
            progress(done);
        }
        if let Some((start, _)) = budget
            && allowed != len
        {
            return Err(Error::SizeLimit(
                start.saturating_add(done).saturating_add(len - allowed),
            ));
        }
        if block.eof {
            break;
        }
    }
    destination.flush().await?;
    drop(reader);
    source.close().await?;
    check_cancel(cancel)
}

/// Read from `source` until `buffer` holds `target` bytes or the file ends.
async fn fill(source: &mut fs::File, buffer: &mut Vec<u8>, target: usize) -> io::Result<()> {
    buffer.reserve(target.saturating_sub(buffer.len()));
    while buffer.len() < target {
        let mut limited = (&mut *source).take((target - buffer.len()) as u64);
        if limited.read_buf(buffer).await? == 0 {
            break;
        }
    }
    Ok(())
}

async fn write_block(mut file: File, offset: u64, data: Vec<u8>) -> Result<(u64, Vec<u8>), Error> {
    file.seek(io::SeekFrom::Start(offset)).await?;
    file.write_all(&data).await?;
    Ok((data.len() as u64, data))
}

/// Upload a local file. The writes of a window are acknowledged in order, so
/// an interrupted upload leaves the contiguous prefix that was acknowledged,
/// plus at most one window of requests that were already on the wire.
pub(crate) async fn write_file(
    source: &mut fs::File,
    destination: &mut File,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let mut buffer = Vec::new();
    fill(source, &mut buffer, REQUEST_LIMIT as usize).await?;
    if buffer.is_empty() {
        return Ok(());
    }
    check_cancel(cancel)?;
    // A single write first: it is cut to the largest size the server accepts.
    let sent = destination.write(&buffer).await?;
    let chunk = sent;
    let mut done = sent as u64;
    progress(done);
    check_cancel(cancel)?;
    let mut offset = destination.offset();
    let mut window = Ordered::new();
    for piece in buffer[sent..].chunks(chunk) {
        window.push(write_block(destination.clone(), offset, piece.to_vec()));
        offset += piece.len() as u64;
    }
    let mut eof = buffer.len() < REQUEST_LIMIT as usize;
    let depth = depth(chunk as u32, WINDOW_BYTES);
    let mut free: Vec<Vec<u8>> = vec![buffer];
    loop {
        while !eof && window.len() < depth {
            let mut data = free.pop().unwrap_or_default();
            data.clear();
            fill(source, &mut data, chunk).await?;
            if data.len() < chunk {
                eof = true;
            }
            if data.is_empty() {
                break;
            }
            let len = data.len() as u64;
            window.push(write_block(destination.clone(), offset, data));
            offset += len;
            check_cancel(cancel)?;
        }
        let Some(result) = window.next().await else {
            break;
        };
        let (len, data) = result?;
        done += len;
        progress(done);
        if free.len() < depth {
            free.push(data);
        }
        check_cancel(cancel)?;
    }
    Ok(())
}

async fn write_part(mut file: File, offset: u64, part: BytesMut) -> Result<BytesMut, Error> {
    file.seek(io::SeekFrom::Start(offset)).await?;
    file.write_all(&part).await?;
    Ok(part)
}

/// Copy between two servers. Every block read is written at the same position
/// of the destination, and both windows are bounded so the data in memory
/// never exceeds `WINDOW_BYTES`.
pub(crate) async fn relay_file(
    source: &mut File,
    destination: &mut File,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let (mut reader, first) = Reader::start(source, cancel, u64::MAX, WINDOW_BYTES / 2).await?;
    let mut writes = Ordered::new();
    let depth = reader.depth;
    let mut offset = destination.offset();
    let mut done = 0u64;
    let mut pending = Some(first);
    loop {
        check_cancel(cancel)?;
        reader.refill();
        let block = match pending.take() {
            Some(block) => block,
            None => match reader.next_block().await {
                Some(block) => block?,
                None => break,
            },
        };
        reader.refill();
        for part in block.parts {
            let len = part.len() as u64;
            writes.push(write_part(destination.clone(), offset, part));
            offset += len;
        }
        while writes.len() >= depth {
            let Some(part) = writes.next().await else {
                break;
            };
            let part = part?;
            done += part.len() as u64;
            progress(done);
            reader.recycle(part);
            check_cancel(cancel)?;
        }
        if block.eof {
            break;
        }
    }
    while let Some(part) = writes.next().await {
        let part = part?;
        done += part.len() as u64;
        progress(done);
        check_cancel(cancel)?;
    }
    check_cancel(cancel)
}

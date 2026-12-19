use super::*;
use tokio::io::AsyncReadExt;

pub(crate) async fn server(
    respond: impl FnMut(u8, &[u8]) -> (u8, Vec<u8>) + Send + 'static,
) -> Sftp {
    serve(None, respond).await
}

/// A scripted server. With `limits` it advertises `limits@openssh.com` with
/// the given maximum read and write lengths; without it the client assumes
/// 20 KiB, as it does for a server that lacks the extension.
pub(crate) async fn serve(
    limits: Option<(u64, u64)>,
    mut respond: impl FnMut(u8, &[u8]) -> (u8, Vec<u8>) + Send + 'static,
) -> Sftp {
    let (client, mut server) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        assert_eq!(server.read_u32().await.unwrap(), 5);
        assert_eq!(server.read_u8().await.unwrap(), 1); // INIT
        assert_eq!(server.read_u32().await.unwrap(), 3);
        let mut version = vec![2, 0, 0, 0, 3]; // VERSION 3
        if limits.is_some() {
            version.extend_from_slice(&[0, 0, 0, 18]);
            version.extend_from_slice(b"limits@openssh.com");
            version.extend_from_slice(&[0, 0, 0, 1, b'1']);
        }
        server.write_u32(version.len() as u32).await.unwrap();
        server.write_all(&version).await.unwrap();
        while let Ok(length) = server.read_u32().await {
            let kind = server.read_u8().await.unwrap();
            let id = server.read_u32().await.unwrap();
            let mut request = vec![0; length as usize - 5];
            server.read_exact(&mut request).await.unwrap();
            let (kind, response) = match (kind, limits) {
                (200, Some((read, write))) => {
                    // packet length, read length, write length, open handles
                    let mut reply = Vec::new();
                    for value in [256 * 1024, read, write, 0] {
                        reply.extend_from_slice(&u64::to_be_bytes(value));
                    }
                    (201, reply)
                }
                _ => respond(kind, &request),
            };
            server.write_u32(5 + response.len() as u32).await.unwrap();
            server.write_u8(kind).await.unwrap();
            server.write_u32(id).await.unwrap();
            server.write_all(&response).await.unwrap();
        }
    });
    let (reader, writer) = tokio::io::split(client);
    Sftp::new(
        writer,
        reader,
        SftpOptions::default().flush_interval(Duration::ZERO),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn staged_read_requests_at_most_one_byte_past_budget() {
    for reserve in [PIPELINE_THRESHOLD + 17, pipeline::WINDOW_BYTES + 17] {
        for extra in [0, 32 * 1024] {
            let size = reserve + extra;
            let sftp = server(move |kind, request| match kind {
                3 => (102, vec![0, 0, 0, 1, 0]), // OPEN -> HANDLE
                4 => (101, vec![0; 12]),         // CLOSE -> STATUS (OK)
                5 => {
                    let offset = u64::from_be_bytes(request[5..13].try_into().unwrap());
                    let count = u32::from_be_bytes(request[13..17].try_into().unwrap());
                    assert!(offset + u64::from(count) <= reserve + 1);
                    let count = size.saturating_sub(offset).min(count.into()) as u32;
                    if count == 0 {
                        (101, vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]) // EOF
                    } else {
                        let mut data = count.to_be_bytes().to_vec();
                        data.resize(4 + count as usize, b'a');
                        (103, data)
                    }
                }
                _ => panic!("unexpected SFTP request {kind}"),
            })
            .await;
            let destination = tempfile::tempfile().unwrap();
            let mut output = fs::File::from_std(destination.try_clone().unwrap());
            let start = 31;
            let limit = start + reserve;
            let result = timeout(
                Duration::from_secs(5),
                read_staged(
                    sftp.open("source").await.unwrap(),
                    &mut output,
                    &|_| {},
                    &AtomicBool::new(false),
                    Some((start, limit)),
                ),
            )
            .await
            .unwrap();
            if extra == 0 {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(Error::SizeLimit(bytes)) if bytes == limit + 1));
            }
            output.flush().await.unwrap();
            assert_eq!(destination.metadata().unwrap().len(), reserve);
            sftp.close().await.unwrap();
        }
    }
}

use std::{
    io::{Read, Seek, Write},
    sync::{Arc, Mutex},
};

/// The OpenSSH limits: 255 KiB per read and per write.
const OPENSSH: Option<(u64, u64)> = Some((261_120, 261_120));
const MAX: usize = 261_120;

fn pattern(offset: u64) -> u8 {
    (offset ^ (offset >> 8) ^ (offset >> 17)) as u8
}

fn pattern_bytes(len: u64) -> Vec<u8> {
    (0..len).map(pattern).collect()
}

/// `(offset, length)` of every request, in the order the server received them.
type Requests = Arc<Mutex<Vec<(u64, u32)>>>;

fn status(code: u32) -> (u8, Vec<u8>) {
    let mut reply = code.to_be_bytes().to_vec();
    reply.extend_from_slice(&[0; 8]);
    (101, reply)
}

fn handle_requests(kind: u8) -> Option<(u8, Vec<u8>)> {
    match kind {
        3 => Some((102, vec![0, 0, 0, 1, 0])), // OPEN -> HANDLE
        4 => Some(status(0)),                  // CLOSE
        _ => None,
    }
}

/// A server holding a file of `size` bytes of `pattern`. A `short` server
/// never returns more than that many bytes for one request.
async fn source_server(
    size: u64,
    short: Option<u32>,
    limits: Option<(u64, u64)>,
) -> (Sftp, Requests) {
    let requests = Requests::default();
    let log = requests.clone();
    let sftp = serve(limits, move |kind, request| {
        if let Some(reply) = handle_requests(kind) {
            return reply;
        }
        assert_eq!(kind, 5, "unexpected SFTP request {kind}"); // READ
        let offset = u64::from_be_bytes(request[5..13].try_into().unwrap());
        let count = u32::from_be_bytes(request[13..17].try_into().unwrap());
        log.lock().unwrap().push((offset, count));
        let count = u64::from(short.map_or(count, |short| short.min(count)))
            .min(size.saturating_sub(offset)) as u32;
        if count == 0 {
            return status(1); // EOF
        }
        let mut data = count.to_be_bytes().to_vec();
        data.extend((offset..offset + u64::from(count)).map(pattern));
        (103, data)
    })
    .await;
    (sftp, requests)
}

/// A server that stores what is written to its single file.
async fn sink_server(limits: Option<(u64, u64)>) -> (Sftp, Arc<Mutex<Vec<u8>>>, Requests) {
    let stored = Arc::new(Mutex::new(Vec::new()));
    let requests = Requests::default();
    let (data, log) = (stored.clone(), requests.clone());
    let sftp = serve(limits, move |kind, request| {
        if let Some(reply) = handle_requests(kind) {
            return reply;
        }
        assert_eq!(kind, 6, "unexpected SFTP request {kind}"); // WRITE
        let offset = u64::from_be_bytes(request[5..13].try_into().unwrap());
        let count = u32::from_be_bytes(request[13..17].try_into().unwrap());
        log.lock().unwrap().push((offset, count));
        let bytes = &request[17..];
        assert_eq!(bytes.len(), count as usize);
        let mut data = data.lock().unwrap();
        let end = offset as usize + bytes.len();
        if data.len() < end {
            data.resize(end, 0);
        }
        data[offset as usize..end].copy_from_slice(bytes);
        status(0)
    })
    .await;
    (sftp, stored, requests)
}

struct Download {
    result: Result<(), Error>,
    bytes: Vec<u8>,
    progress: Vec<u64>,
}

async fn download(
    sftp: &Sftp,
    budget: Option<(u64, u64)>,
    cancel: &AtomicBool,
    stop_at: Option<u64>,
) -> Download {
    let file = tempfile::tempfile().unwrap();
    let mut output = fs::File::from_std(file.try_clone().unwrap());
    let progress = Mutex::new(Vec::new());
    let result = timeout(
        Duration::from_secs(20),
        read_staged(
            sftp.open("source").await.unwrap(),
            &mut output,
            &|done| {
                progress.lock().unwrap().push(done);
                if stop_at.is_some_and(|stop| done >= stop) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            cancel,
            budget,
        ),
    )
    .await
    .expect("download stalled");
    output.flush().await.unwrap();
    let mut bytes = Vec::new();
    let mut file = file;
    file.rewind().unwrap();
    file.read_to_end(&mut bytes).unwrap();
    Download {
        result,
        bytes,
        progress: progress.into_inner().unwrap(),
    }
}

fn assert_monotonic(progress: &[u64], total: u64) {
    assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(progress.last().copied().unwrap_or(0), total);
}

#[tokio::test]
async fn staged_read_returns_every_byte_in_order_for_awkward_sizes() {
    let sizes = [
        0,
        1,
        1000,
        MAX as u64 - 1,
        MAX as u64,
        MAX as u64 + 1,
        3 * MAX as u64 + 12_345,
        // More than one window of requests, not a multiple of the request size.
        40 * MAX as u64 + 7,
    ];
    for (limits, short) in [
        (OPENSSH, None),
        // Servers may answer with less than requested before the end.
        (OPENSSH, Some(100_000)),
        (OPENSSH, Some(4097)),
        // Without the extension the client assumes 20 KiB requests.
        (None, None),
        (None, Some(5000)),
    ] {
        for size in sizes {
            if limits.is_none() && size > 5 * MAX as u64 {
                continue;
            }
            let (sftp, requests) = source_server(size, short, limits).await;
            let result = download(&sftp, None, &AtomicBool::new(false), None).await;
            result.result.unwrap_or_else(|error| {
                panic!("size {size}, limits {limits:?}, short {short:?}: {error}")
            });
            assert!(
                result.bytes == pattern_bytes(size),
                "size {size}, limits {limits:?}, short {short:?}"
            );
            assert_monotonic(&result.progress, size);
            let largest = limits.map_or(20_480, |(read, _)| read as u32);
            assert!(
                requests
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|&(_, count)| count <= largest.max(256 * 1024))
            );
            sftp.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn staged_read_requests_one_full_size_block_after_the_probe() {
    let size = 100 * MAX as u64;
    let (sftp, requests) = source_server(size, None, OPENSSH).await;
    let result = download(&sftp, None, &AtomicBool::new(false), None).await;
    result.result.unwrap();
    assert!(result.bytes == pattern_bytes(size));
    {
        // One request of the negotiated size per block, in file order.
        let requests = requests.lock().unwrap();
        let inside: Vec<_> = requests
            .iter()
            .filter(|(offset, _)| *offset < size)
            .collect();
        assert_eq!(inside.len(), 100);
        // The client cuts the probe to the negotiated limit too.
        assert!(inside.iter().all(|&&(_, count)| count as usize == MAX));
        assert!(requests.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }
    sftp.close().await.unwrap();
}

#[tokio::test]
async fn staged_read_stops_at_the_budget_and_rejects_one_byte_more() {
    // The budget is `start..limit`; the file is `allowed` bytes plus `extra`.
    let allowed = 5 * MAX as u64 + 1000;
    let (start, limit) = (17, 17 + allowed);
    for limits in [OPENSSH, None] {
        for (extra, fits) in [(0, true), (1, false), (MAX as u64, false)] {
            let size = allowed + extra;
            let (sftp, requests) = source_server(size, None, limits).await;
            let result = download(&sftp, Some((start, limit)), &AtomicBool::new(false), None).await;
            match result.result {
                Ok(()) => assert!(fits),
                Err(Error::SizeLimit(bytes)) => {
                    assert!(!fits);
                    assert_eq!(bytes, limit + 1);
                }
                Err(error) => panic!("{error}"),
            }
            // The bytes that fit are always written, never more.
            assert!(result.bytes == pattern_bytes(allowed), "{limits:?} {extra}");
            assert!(
                requests
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|&(offset, count)| offset + u64::from(count) <= allowed + 1)
            );
            sftp.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn staged_read_with_an_empty_budget_probes_one_byte() {
    for (size, fits) in [(0, true), (1, false)] {
        let (sftp, requests) = source_server(size, None, OPENSSH).await;
        let result = download(&sftp, Some((5, 5)), &AtomicBool::new(false), None).await;
        assert_eq!(result.result.is_ok(), fits);
        assert!(result.bytes.is_empty());
        assert!(
            requests
                .lock()
                .unwrap()
                .iter()
                .all(|&(offset, count)| offset == 0 && count == 1)
        );
        sftp.close().await.unwrap();
    }
}

#[tokio::test]
async fn staged_read_rejects_an_empty_data_packet() {
    let sftp = serve(OPENSSH, |kind, _| {
        handle_requests(kind).unwrap_or((103, vec![0, 0, 0, 0]))
    })
    .await;
    let result = download(&sftp, None, &AtomicBool::new(false), None).await;
    assert!(
        matches!(result.result, Err(Error::Io(ref error)) if error.kind() == io::ErrorKind::UnexpectedEof),
        "{:?}",
        result.result
    );
}

#[tokio::test]
async fn staged_read_reports_a_server_error_after_earlier_data() {
    let sftp = serve(OPENSSH, |kind, request| {
        if let Some(reply) = handle_requests(kind) {
            return reply;
        }
        let offset = u64::from_be_bytes(request[5..13].try_into().unwrap());
        if offset >= 3 * MAX as u64 {
            return status(4); // FAILURE
        }
        let mut data = (MAX as u32).to_be_bytes().to_vec();
        data.extend((offset..offset + MAX as u64).map(pattern));
        (103, data)
    })
    .await;
    let result = download(&sftp, None, &AtomicBool::new(false), None).await;
    assert!(result.result.is_err());
    // What arrived before the failure was written in order.
    assert!(result.bytes == pattern_bytes(result.bytes.len() as u64));
    assert!(result.bytes.len() <= 3 * MAX);
}

#[tokio::test]
async fn staged_read_stops_promptly_when_cancelled() {
    let size = 64 * 1024 * 1024;
    let (sftp, requests) = source_server(size, None, OPENSSH).await;
    let cancel = AtomicBool::new(false);
    let result = download(&sftp, None, &cancel, Some(2 * 1024 * 1024)).await;
    assert!(matches!(result.result, Err(Error::Cancelled)));
    let written = result.bytes.len() as u64;
    assert!(written >= 2 * 1024 * 1024 && written < size);
    assert!(result.bytes == pattern_bytes(written));
    // Only the window beyond the cancellation point was requested, and every
    // request is answered or dropped: the session stays usable.
    let asked = requests.lock().unwrap().len() as u64;
    assert!(asked * (MAX as u64) < written + 80 * MAX as u64, "{asked}");
    timeout(Duration::from_secs(5), sftp.close())
        .await
        .expect("session did not close")
        .unwrap();
}

async fn upload(
    sftp: &Sftp,
    size: u64,
    cancel: &AtomicBool,
    stop_at: Option<u64>,
) -> (Result<(), Error>, Vec<u64>) {
    let mut local = tempfile::tempfile().unwrap();
    // Write in pieces to keep big sources cheap.
    for start in (0..size).step_by(1 << 20) {
        let end = (start + (1 << 20)).min(size);
        local
            .write_all(&(start..end).map(pattern).collect::<Vec<_>>())
            .unwrap();
    }
    local.rewind().unwrap();
    let mut source = fs::File::from_std(local);
    let mut destination = sftp
        .options()
        .write(true)
        .create(true)
        .open("destination")
        .await
        .unwrap();
    let progress = Mutex::new(Vec::new());
    let result = timeout(
        Duration::from_secs(20),
        write_file(
            &mut source,
            &mut destination,
            &|done| {
                progress.lock().unwrap().push(done);
                if stop_at.is_some_and(|stop| done >= stop) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            cancel,
        ),
    )
    .await
    .expect("upload stalled");
    destination.close().await.unwrap();
    (result, progress.into_inner().unwrap())
}

#[tokio::test]
async fn upload_writes_every_byte_in_order_for_awkward_sizes() {
    let sizes = [
        0,
        1,
        1000,
        MAX as u64 - 1,
        MAX as u64,
        MAX as u64 + 1,
        256 * 1024,
        3 * MAX as u64 + 12_345,
        40 * MAX as u64 + 7,
    ];
    for limits in [OPENSSH, Some((32_768, 32_768)), None] {
        for size in sizes {
            if limits.is_none_or(|(_, write)| write < 100_000) && size > 5 * MAX as u64 {
                continue;
            }
            let (sftp, stored, requests) = sink_server(limits).await;
            let (result, progress) = upload(&sftp, size, &AtomicBool::new(false), None).await;
            result.unwrap_or_else(|error| panic!("size {size}, limits {limits:?}: {error}"));
            assert!(
                *stored.lock().unwrap() == pattern_bytes(size),
                "size {size}, limits {limits:?}"
            );
            assert_monotonic(&progress, size);
            // Requests arrive back to back, in file order, within the limit.
            let largest = limits.map_or(20_480, |(_, write)| write as u32);
            let mut next = 0;
            for &(offset, count) in requests.lock().unwrap().iter() {
                assert_eq!(offset, next, "size {size}, limits {limits:?}");
                assert!(count <= largest && count > 0);
                next += u64::from(count);
            }
            assert_eq!(next, size);
            sftp.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn upload_stops_promptly_when_cancelled() {
    let size = 64 * 1024 * 1024;
    let (sftp, stored, requests) = sink_server(OPENSSH).await;
    let cancel = AtomicBool::new(false);
    let (result, progress) = upload(&sftp, size, &cancel, Some(2 * 1024 * 1024)).await;
    assert!(matches!(result, Err(Error::Cancelled)));
    let acknowledged = progress.last().copied().unwrap();
    assert!(acknowledged >= 2 * 1024 * 1024 && acknowledged < size);
    // The file holds a contiguous prefix: nothing beyond the window was sent
    // and nothing was skipped.
    let sent: u64 = requests
        .lock()
        .unwrap()
        .iter()
        .map(|&(_, count)| u64::from(count))
        .sum();
    assert!(sent < acknowledged + 80 * MAX as u64, "{sent}");
    {
        let stored = stored.lock().unwrap();
        assert!(stored[..acknowledged as usize] == pattern_bytes(acknowledged)[..]);
        assert_eq!(stored.len() as u64, sent);
    }
    timeout(Duration::from_secs(5), sftp.close())
        .await
        .expect("session did not close")
        .unwrap();
}

#[tokio::test]
async fn relay_copies_every_byte_in_order_between_servers() {
    for size in [
        0,
        1,
        MAX as u64 - 1,
        MAX as u64,
        MAX as u64 + 1,
        3 * MAX as u64 + 12_345,
        70 * MAX as u64 + 5,
    ] {
        for short in [None, Some(100_000)] {
            let (from, _) = source_server(size, short, OPENSSH).await;
            let (to, stored, requests) = sink_server(OPENSSH).await;
            let mut source = from.open("source").await.unwrap();
            let mut destination = to
                .options()
                .write(true)
                .create(true)
                .open("destination")
                .await
                .unwrap();
            let progress = Mutex::new(Vec::new());
            timeout(
                Duration::from_secs(20),
                relay_file(
                    &mut source,
                    &mut destination,
                    &|done| progress.lock().unwrap().push(done),
                    &AtomicBool::new(false),
                ),
            )
            .await
            .expect("relay stalled")
            .unwrap_or_else(|error| panic!("size {size}, short {short:?}: {error}"));
            assert!(
                *stored.lock().unwrap() == pattern_bytes(size),
                "size {size}"
            );
            assert_monotonic(&progress.into_inner().unwrap(), size);
            let mut next = 0;
            for &(offset, count) in requests.lock().unwrap().iter() {
                assert_eq!(offset, next);
                next += u64::from(count);
            }
            assert_eq!(next, size);
            let _ = tokio::join!(source.close(), destination.close());
            from.close().await.unwrap();
            to.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn relay_stops_promptly_when_cancelled() {
    let size = 64 * 1024 * 1024;
    let (from, reads) = source_server(size, None, OPENSSH).await;
    let (to, stored, _) = sink_server(OPENSSH).await;
    let mut source = from.open("source").await.unwrap();
    let mut destination = to
        .options()
        .write(true)
        .create(true)
        .open("destination")
        .await
        .unwrap();
    let cancel = AtomicBool::new(false);
    let result = timeout(
        Duration::from_secs(20),
        relay_file(
            &mut source,
            &mut destination,
            &|done| {
                if done >= 2 * 1024 * 1024 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        ),
    )
    .await
    .expect("relay stalled");
    assert!(matches!(result, Err(Error::Cancelled)));
    let read: u64 = reads
        .lock()
        .unwrap()
        .iter()
        .map(|&(_, count)| u64::from(count))
        .sum();
    assert!(read < 2 * 1024 * 1024 + 80 * MAX as u64, "{read}");
    let _ = tokio::join!(source.close(), destination.close());
    timeout(Duration::from_secs(5), from.close())
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(5), to.close())
        .await
        .unwrap()
        .unwrap();
    assert!(stored.lock().unwrap().len() < size as usize);
}

#[test]
fn reads_owner_names_from_openssh_longnames() {
    assert_eq!(
        longname_owner(
            b"-rw-r--r--    1 alice    staff         123 Dec 18 10:00 notes.txt",
            Some(123)
        ),
        Some(("alice", "staff"))
    );
    assert_eq!(
        longname_owner(
            b"drwxr-sr-x    2 deploy2  www-data     4096 Jan  3  2025 my dir",
            None
        ),
        Some(("deploy2", "www-data"))
    );
    assert_eq!(
        longname_owner(
            b"lrwxrwxrwx    1 user_01 g1 7 Dec 18 10:00 link -> target",
            Some(7)
        ),
        Some(("user_01", "g1"))
    );
    // Servers that know no names print the numeric ids.
    assert_eq!(
        longname_owner(
            b"-rw-r--r--    1 1000     1000      5 Dec 18 10:00 a",
            Some(5)
        ),
        None
    );
    assert_eq!(
        longname_owner(
            b"-rw-r--r--    1 alice    1000      5 Dec 18 10:00 a",
            Some(5)
        ),
        None
    );
    for malformed in [
        &b""[..],
        b"notes.txt",
        b"-rw-r--r-- 1 alice",
        b"-rw-r--r-- x alice staff 5 Dec 18 10:00 a",
        b"rw-r--r--  1 alice staff 5 Dec 18 10:00 a",
        b"-rw-r--r-- 1 alice staff five Dec 18 10:00 a",
        b"-rw-r--r-- 1 al\xffice staff 5 Dec 18 10:00 a",
        b"12/18/2026  10:00 AM    5 notes.txt",
    ] {
        assert_eq!(longname_owner(malformed, Some(5)), None, "{malformed:?}");
    }
    // A size that disagrees with the attributes means another layout.
    assert_eq!(
        longname_owner(b"-rw-r--r-- 1 alice staff 6 Dec 18 10:00 a", Some(5)),
        None
    );
}

#[test]
fn listing_names_share_one_allocation() {
    let mut names = Names::default();
    let first = names.get("alice");
    let again = names.get("alice");
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(&*names.get("staff"), "staff");
}

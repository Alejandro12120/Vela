//! Background work for the workspace. vela-core's SSH and SFTP calls are
//! futures that need no particular executor, so each job blocks on its future
//! on a short-lived thread, pushes its result to the inbox and wakes Rune,
//! whose `poll` then applies it on the UI thread.

use std::{
    future::Future,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake},
};

use rune::Waker;

/// Drives a future to completion on the current thread.
pub fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::park();
    }
}

/// Results waiting for the UI thread, plus the waker that schedules `poll`.
pub struct Inbox<E> {
    events: Arc<Mutex<Vec<E>>>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl<E> Clone for Inbox<E> {
    fn clone(&self) -> Self {
        Self {
            events: self.events.clone(),
            waker: self.waker.clone(),
        }
    }
}

impl<E> Default for Inbox<E> {
    fn default() -> Self {
        Self {
            events: Arc::default(),
            waker: Arc::default(),
        }
    }
}

impl<E: Send + 'static> Inbox<E> {
    /// Set once the window exists. Events pushed before stay queued.
    pub fn set_waker(&self, waker: Waker) {
        *self.waker.lock().unwrap() = Some(waker);
        self.wake();
    }

    /// Another inbox that wakes the same `poll`.
    pub fn sibling<F>(&self) -> Inbox<F> {
        Inbox {
            events: Arc::default(),
            waker: self.waker.clone(),
        }
    }

    pub fn push(&self, event: E) {
        self.events.lock().unwrap().push(event);
        self.wake();
    }

    fn wake(&self) {
        if let Some(waker) = self.waker.lock().unwrap().as_ref() {
            waker();
        }
    }

    pub fn take(&self) -> Vec<E> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    /// Runs `job` on its own thread and queues what it returns.
    pub fn spawn(&self, name: &str, job: impl FnOnce() -> E + Send + 'static) {
        let inbox = self.clone();
        std::thread::Builder::new()
            .name(format!("vela-rune-{name}"))
            .spawn(move || inbox.push(job()))
            .expect("worker thread");
    }

    /// Runs `job` on its own thread; it may push any number of events.
    pub fn spawn_with(&self, name: &str, job: impl FnOnce(Inbox<E>) + Send + 'static) {
        let inbox = self.clone();
        std::thread::Builder::new()
            .name(format!("vela-rune-{name}"))
            .spawn(move || job(inbox))
            .expect("worker thread");
    }
}

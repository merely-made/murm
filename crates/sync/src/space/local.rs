use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, PoisonError};

use tokio::sync::{mpsc, oneshot};
use tokio::task::LocalSet;

type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;
type Job = Box<dyn FnOnce() -> LocalFuture<()> + Send>;

pub(crate) struct LocalRunner {
    jobs: Mutex<Option<mpsc::UnboundedSender<Job>>>,
    done: Mutex<Option<oneshot::Receiver<()>>>,
}

impl LocalRunner {
    pub(crate) fn new() -> Self {
        let handle = tokio::runtime::Handle::current();
        let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
        let (done_tx, done) = oneshot::channel();
        std::thread::Builder::new()
            .name("murm-space-lane".into())
            .spawn(move || {
                let local = LocalSet::new();
                handle.block_on(local.run_until(async move {
                    while let Some(job) = queue.recv().await {
                        tokio::task::spawn_local(job());
                    }
                }));
                let _context = handle.enter();
                drop(local);
                let _ = done_tx.send(());
            })
            .expect("spawn a space lane thread");
        Self {
            jobs: Mutex::new(Some(jobs)),
            done: Mutex::new(Some(done)),
        }
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> LocalFuture<T> + Send + 'static,
    ) -> impl Future<Output = Option<T>> + Send + 'static {
        let (cancel, cancelled) = oneshot::channel::<Infallible>();
        let (out_tx, out) = oneshot::channel();
        let wrapped: Job = Box::new(move || {
            Box::pin(async move {
                tokio::select! {
                    value = job() => { let _ = out_tx.send(value); },
                    _ = cancelled => {},
                }
            })
        });
        let queued = self
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|jobs| jobs.send(wrapped).is_ok());
        async move {
            let _cancel = cancel;
            if queued { out.await.ok() } else { None }
        }
    }

    pub(crate) async fn close(&self) {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let done = self
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(done) = done {
            let _ = done.await;
        }
    }
}

use p2panda_core::Operation;
use p2panda_sync::ToSync;
use tokio::sync::{mpsc, watch};

const LIVE_BACKLOG: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the live sync session has ended")]
pub struct LiveClosed;

pub struct LiveSender<E> {
    tx: mpsc::Sender<ToSync<Operation<E>>>,
    started: watch::Receiver<bool>,
}

impl<E> Clone for LiveSender<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            started: self.started.clone(),
        }
    }
}

impl<E> LiveSender<E> {
    pub async fn send(&self, operation: Operation<E>) -> Result<(), LiveClosed> {
        self.tx
            .send(ToSync::Payload(operation))
            .await
            .map_err(|_| LiveClosed)
    }

    pub async fn close(&self) -> Result<(), LiveClosed> {
        self.tx.send(ToSync::Close).await.map_err(|_| LiveClosed)
    }

    pub async fn started(&self) -> Result<(), LiveClosed> {
        let mut started = self.started.clone();
        started
            .wait_for(|live| *live)
            .await
            .map(|_| ())
            .map_err(|_| LiveClosed)
    }

    pub fn is_live(&self) -> bool {
        *self.started.borrow()
    }
}

pub(crate) struct LiveSession<E> {
    pub(crate) rx: mpsc::Receiver<ToSync<Operation<E>>>,
    pub(crate) started: watch::Sender<bool>,
}

pub(crate) fn channel<E>() -> (LiveSession<E>, LiveSender<E>) {
    let (tx, rx) = mpsc::channel(LIVE_BACKLOG);
    let (started_tx, started_rx) = watch::channel(false);
    (
        LiveSession {
            rx,
            started: started_tx,
        },
        LiveSender {
            tx,
            started: started_rx,
        },
    )
}

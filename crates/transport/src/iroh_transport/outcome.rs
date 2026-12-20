use std::sync::Arc;

use iroh::EndpointAddr;
use iroh::endpoint::Connection;
use tokio::sync::broadcast;

use crate::PeerID;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionDirection {
    Inbound,
    Outbound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionOutcome {
    pub peer: PeerID,
    pub direction: ConnectionDirection,
    pub succeeded: bool,
    pub observed: Option<EndpointAddr>,
}

#[derive(Clone, Debug)]
pub(crate) struct Outcomes {
    tx: broadcast::Sender<Arc<ConnectionOutcome>>,
}

impl Outcomes {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            tx: broadcast::channel(capacity.max(1)).0,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Arc<ConnectionOutcome>> {
        self.tx.subscribe()
    }

    fn emit(&self, outcome: ConnectionOutcome) {
        let _ = self.tx.send(Arc::new(outcome));
    }

    pub(crate) fn inbound(&self, connection: &Connection) {
        let Ok(peer) = PeerID::from_bytes(connection.remote_id().as_bytes()) else {
            return;
        };
        let observed = EndpointAddr {
            id: connection.remote_id(),
            addrs: connection
                .paths()
                .iter()
                .map(|path| path.remote_addr().clone())
                .collect(),
        };
        self.emit(ConnectionOutcome {
            peer,
            direction: ConnectionDirection::Inbound,
            succeeded: true,
            observed: (!observed.addrs.is_empty()).then_some(observed),
        });
    }

    pub(crate) fn outbound(&self, peer: PeerID, succeeded: bool) {
        self.emit(ConnectionOutcome {
            peer,
            direction: ConnectionDirection::Outbound,
            succeeded,
            observed: None,
        });
    }
}

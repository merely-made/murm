use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use iroh::endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks};

#[derive(Clone, Debug, Default)]
pub(crate) struct OpenConnections {
    counts: Arc<Mutex<HashMap<[u8; 32], usize>>>,
}

impl OpenConnections {
    pub(crate) fn count(&self, peer: &[u8; 32]) -> usize {
        self.counts.lock().unwrap().get(peer).copied().unwrap_or(0)
    }

    fn opened(&self, peer: [u8; 32]) {
        *self.counts.lock().unwrap().entry(peer).or_default() += 1;
    }

    fn closed(&self, peer: &[u8; 32]) {
        let mut counts = self.counts.lock().unwrap();
        if let Some(open) = counts.get_mut(peer) {
            *open -= 1;
            if *open == 0 {
                counts.remove(peer);
            }
        }
    }
}

impl EndpointHooks for OpenConnections {
    fn after_handshake<'a>(
        &'a self,
        conn: &'a Connection,
    ) -> impl Future<Output = AfterHandshakeOutcome> + Send + 'a {
        let peer = *conn.remote_id().as_bytes();
        self.opened(peer);
        let closed = conn.weak_handle().closed();
        let counts = self.clone();
        tokio::spawn(async move {
            closed.await;
            counts.closed(&peer);
        });
        async { AfterHandshakeOutcome::accept() }
    }
}

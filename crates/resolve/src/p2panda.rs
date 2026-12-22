use murm_sync::sync_lane::SyncLane;
use murm_sync::{IrohOverlay, StreamSyncOutcome};
use stickleback::edition::edition_topic;
use transport::Transport;
use transport::security::SetupLimits;

use crate::carrier::{Ask, Carrier, Local, PullError, Route, short};
use crate::wire::{Pull, release_alpn};

pub struct P2pandaAdapter {
    transport: IrohOverlay,
}

impl P2pandaAdapter {
    pub fn new(transport: IrohOverlay) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &IrohOverlay {
        &self.transport
    }
}

impl Carrier for P2pandaAdapter {
    fn name(&self) -> &'static str {
        "p2panda"
    }

    fn routes<'a>(&'a self, ask: &'a Ask<'a>) -> Local<'a, Vec<Route>> {
        Box::pin(async move {
            let topic = *edition_topic(&ask.key).as_bytes();
            let local = self.transport.local_peer_id();
            let _ = self.transport.add_topics(local, &[topic]).await;
            let known = self
                .transport
                .peers_for_topic(topic)
                .await
                .unwrap_or_default();
            let mut routes: Vec<_> = known
                .into_iter()
                .filter(|known| known.reachable)
                .map(|known| Route {
                    label: format!("p2panda peer {}", short(&known.peer)),
                    peer: Some(known.peer),
                    expected: None,
                    addr: None,
                })
                .collect();
            for hint in ask.hints {
                if let crate::Hint::Peer(peer) = hint
                    && !routes.iter().any(|route| route.peer == Some(*peer))
                {
                    routes.push(Route {
                        label: format!("p2panda hinted peer {}", short(peer)),
                        peer: Some(*peer),
                        expected: None,
                        addr: None,
                    });
                }
            }
            routes
        })
    }

    fn pull<'a>(
        &'a self,
        route: &'a Route,
        _ask: &'a Ask<'a>,
        session: Pull,
    ) -> Local<'a, Result<StreamSyncOutcome, PullError>> {
        Box::pin(async move {
            let peer = route.peer.ok_or(PullError::Unusable)?;
            let lane = SyncLane::new(release_alpn(), 4, SetupLimits::default());
            Ok(lane
                .dial_native(self.transport.carrier(), peer, session)
                .await?)
        })
    }
}

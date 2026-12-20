mod connection;
mod ids;
mod native;
mod pool;
mod stream;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, mpsc};
use tokio::time::timeout;

use crate::noise::read_len_prefixed;
use crate::{AcceptedSession, Alpn, IngressContext, RateClass, TransportError};

pub use native::{MUX_STREAM_PROFILE, MUX_STREAM_PROFILE_VERSION};
pub use stream::MuxStream;

pub(crate) use connection::Refusal;
pub(crate) use pool::{Mux, Turns};
use stream::Counted;

pub const MUX_PROTOCOL: &str = "/yamux/1.0.0";
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_PENDING_CONNECTIONS: usize = 16;
pub(crate) const MAX_PROTOCOL_BYTES: usize = 512;
const QUEUE: usize = 16;
const WINDOW: usize = 256 * 1024;
const CONSTRAINED_STREAMS: usize = 32;
const DEFAULT_STREAMS: usize = 512;

pub(crate) fn settings(rate: Option<RateClass>) -> (yamux::Config, usize) {
    let mut config = yamux::Config::default();
    let streams = match rate {
        Some(RateClass::Constrained | RateClass::Narrowband) => {
            config
                .set_max_num_streams(CONSTRAINED_STREAMS)
                .set_max_connection_receive_window(Some(CONSTRAINED_STREAMS * WINDOW))
                .set_split_send_size(4 * 1024);
            CONSTRAINED_STREAMS
        },
        Some(RateClass::Broadband) | None => DEFAULT_STREAMS,
    };
    (config, streams * 3 / 4)
}

pub(crate) struct Inbound {
    routes: HashMap<Alpn, mpsc::Sender<AcceptedSession<MuxStream>>>,
    context: IngressContext,
}

pub(crate) struct Queues(HashMap<Alpn, Arc<Mutex<mpsc::Receiver<AcceptedSession<MuxStream>>>>>);

pub(crate) fn queues(alpns: Vec<Alpn>, context: IngressContext) -> (Inbound, Queues) {
    let mut routes = HashMap::new();
    let mut receivers = HashMap::new();
    for alpn in alpns {
        let (send, receive) = mpsc::channel(QUEUE);
        routes.insert(alpn.clone(), send);
        receivers.insert(alpn, Arc::new(Mutex::new(receive)));
    }
    (Inbound { routes, context }, Queues(receivers))
}

impl Queues {
    pub(crate) async fn accept(
        &self,
        alpn: &Alpn,
    ) -> Result<AcceptedSession<MuxStream>, TransportError> {
        let queue = self
            .0
            .get(alpn)
            .cloned()
            .ok_or(TransportError::AlpnNotRegistered)?;
        let mut receive = queue.lock().await;
        receive.recv().await.ok_or(TransportError::Closed)
    }
}

async fn route(inbound: Arc<Inbound>, mut counted: Counted, deadline: Duration) {
    let Ok(Ok(name)) = timeout(
        deadline,
        read_len_prefixed(&mut counted.stream, MAX_PROTOCOL_BYTES),
    )
    .await
    else {
        return;
    };
    let protocol = Alpn::from_bytes(name);
    let Some(queue) = inbound.routes.get(&protocol) else {
        return;
    };
    let peer = counted.shared().facts.peer();
    let _ = queue.try_send(AcceptedSession::new(
        MuxStream::new(counted, protocol.clone()),
        protocol,
        Some(peer),
        inbound.context,
    ));
}

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("mux: {context}: {error}"))
}

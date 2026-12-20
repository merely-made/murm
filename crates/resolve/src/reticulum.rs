use identity::Ed25519Keypair;
use transport::ReticulumTransport;

use crate::carrier::TransportAdapter;

pub fn reticulum_adapter(
    transport: ReticulumTransport,
    noise_key: Ed25519Keypair,
) -> TransportAdapter<ReticulumTransport> {
    TransportAdapter::new("reticulum", transport, noise_key)
        .announced(ReticulumTransport::announced_peers)
        .routed(|transport, route| transport.add_route(route).ok())
}

use identity::Ed25519Keypair;
use transport::hidden_transport::{HiddenSession, HiddenTransport};

use crate::carrier::TransportAdapter;
use crate::hint::Hint;

#[cfg(feature = "i2p")]
pub fn i2p_adapter(
    transport: transport::i2p_transport::I2pTransport,
    noise_key: Ed25519Keypair,
) -> TransportAdapter<transport::i2p_transport::I2pTransport> {
    TransportAdapter::new("i2p", transport, noise_key).routed(|transport, hint| match hint {
        Hint::I2p(ticket) => transport.add_peer_ticket(ticket).ok(),
        _ => None,
    })
}

pub fn onion_adapter<S: HiddenSession>(
    transport: HiddenTransport<S>,
    noise_key: Ed25519Keypair,
) -> TransportAdapter<HiddenTransport<S>> {
    TransportAdapter::new(S::CARRIER, transport, noise_key).routed(|transport, hint| match hint {
        Hint::Onion(ticket) => transport.add_peer_ticket(ticket).ok(),
        _ => None,
    })
}

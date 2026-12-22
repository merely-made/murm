use identity::Ed25519Keypair;
use transport::i2p_transport::I2pTransport;

use crate::carrier::TransportAdapter;
use crate::hint::Hint;

pub fn i2p_adapter(
    transport: I2pTransport,
    noise_key: Ed25519Keypair,
) -> TransportAdapter<I2pTransport> {
    TransportAdapter::new("i2p", transport, noise_key).routed(|transport, hint| match hint {
        Hint::I2p(ticket) => transport.add_peer_ticket(ticket).ok(),
        _ => None,
    })
}

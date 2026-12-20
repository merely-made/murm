use identity::{Ed25519Keypair, Ed25519Signature};
use retinue::destination::DestinationName;
use retinue::identity::Identity;

use crate::PeerID;

const LEGACY_APP_DATA_LEN: usize = 32 + 64;

fn binding_message(peer_id: &PeerID, name: &DestinationName, identity: &Identity) -> Vec<u8> {
    let mut msg = Vec::with_capacity(32 + 32 + 32 + 10);
    msg.extend_from_slice(identity.x25519_bytes());
    msg.extend_from_slice(identity.ed25519_bytes());
    msg.extend_from_slice(&peer_id.to_bytes());
    msg.extend_from_slice(name.name_hash().as_slice());
    msg
}

pub(super) fn build_app_data(
    peer_id: &PeerID,
    _name: &DestinationName,
    identity: &Identity,
    master: &Ed25519Keypair,
) -> Vec<u8> {
    debug_assert_eq!(identity.ed25519_bytes(), &peer_id.to_bytes());
    debug_assert_eq!(master.public_key().to_bytes(), peer_id.to_bytes());
    Vec::new()
}

pub(super) fn recover_peer_id(
    app_data: &[u8],
    name: &DestinationName,
    identity: &Identity,
) -> Option<PeerID> {
    if app_data.is_empty() {
        return PeerID::from_bytes(identity.ed25519_bytes()).ok();
    }
    if app_data.len() < LEGACY_APP_DATA_LEN {
        return None;
    }
    let peer_bytes: [u8; 32] = app_data[..32].try_into().ok()?;
    let peer_id = PeerID::from_bytes(&peer_bytes).ok()?;
    let sig_bytes: [u8; 64] = app_data[32..96].try_into().ok()?;
    let signature = Ed25519Signature::from_bytes(&sig_bytes);

    if peer_id
        .public_key()
        .verify(&binding_message(&peer_id, name, identity), &signature)
    {
        Some(peer_id)
    } else {
        None
    }
}

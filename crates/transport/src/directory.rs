mod door;
#[cfg(test)]
mod tests;

pub use door::{
    DoorError, DoorLimits, Offered, PersonaError, Presented, accept_at_door, dial_at_door,
    read_offered, send_offered, take_presented,
};

pub use insigne::Uuid;
use insigne::document::Role;
pub use insigne::document::directory::{Directory, Taken};
use insigne::document::directory::{Listed, Unlisted};

use crate::{AcceptedSession, Alpn, OutboundSession, PeerID, Transport, TransportError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedAddress {
    pub carrier: String,
    pub kind: String,
    pub endpoint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedDevice {
    pub persona: Uuid,
    pub master: [u8; 32],
    pub tag: String,
    pub label: String,
    pub author: Option<[u8; 32]>,
    pub carrier: PeerID,
    pub addresses: Vec<PublishedAddress>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("no verified document lists the key")]
    Unlisted,
    #[error("more than one place lists the key")]
    Contested,
    #[error("the author's label lists no usable carrier key")]
    NoCarrier,
    #[error("the transport authenticated no peer")]
    Unauthenticated,
}

pub fn route(directory: &Directory, author: &[u8; 32]) -> Result<ListedDevice, Refused> {
    device(directory.author(author))
}

pub fn route_of(
    directory: &Directory,
    persona: &Uuid,
    author: &[u8; 32],
) -> Result<ListedDevice, Refused> {
    device(directory.author_of(persona, author))
}

pub async fn dial<T: Transport>(
    transport: &T,
    device: &ListedDevice,
    alpn: Alpn,
) -> Result<OutboundSession<T::Stream>, TransportError> {
    for address in &device.addresses {
        transport
            .learn_address(device.carrier, &address.carrier, &address.endpoint)
            .await?;
    }
    transport.connect_session(device.carrier, alpn).await
}

pub fn admit<S>(
    directory: &Directory,
    session: &AcceptedSession<S>,
) -> Result<ListedDevice, Refused> {
    let peer = session.peer.ok_or(Refused::Unauthenticated)?;
    device(directory.carrier(&peer.to_bytes()))
}

pub fn admit_of<S>(
    directory: &Directory,
    persona: &Uuid,
    session: &AcceptedSession<S>,
) -> Result<ListedDevice, Refused> {
    let peer = session.peer.ok_or(Refused::Unauthenticated)?;
    device(directory.carrier_of(persona, &peer.to_bytes()))
}

fn device(listed: Result<Listed<'_>, Unlisted>) -> Result<ListedDevice, Refused> {
    let listed = listed.map_err(|unlisted| match unlisted {
        Unlisted::Absent => Refused::Unlisted,
        Unlisted::Contested => Refused::Contested,
    })?;
    let carrier = listed.key(Role::Carrier);
    let carrier = carrier.and_then(|key| PeerID::from_bytes(key).ok());
    let addresses = listed
        .services()
        .map(|(carrier, service)| PublishedAddress {
            carrier: carrier.into(),
            kind: service.kind().into(),
            endpoint: service.endpoint().into(),
        });
    Ok(ListedDevice {
        persona: listed.persona(),
        master: *listed.master(),
        tag: listed.tag().into(),
        label: listed.label().into(),
        author: listed.key(Role::Author).copied(),
        carrier: carrier.ok_or(Refused::NoCarrier)?,
        addresses: addresses.collect(),
    })
}

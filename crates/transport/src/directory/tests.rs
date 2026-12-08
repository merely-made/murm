// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Two devices of one persona on the memory mesh, each dialed by its own
//! author key and admitted by its carrier key; a dropped device, an unlisted
//! carrier and a contested key refused.

use std::convert::Infallible;

use identity::Ed25519Keypair;
use insigne::document::Role;
use insigne::document::device::{DeviceDocument, Service};
use insigne::document::persona::PersonaDocument;
use insigne::persona_uuid;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::memory::{CARRIER_NAME, MemoryTransport};

mod door;
use crate::{IngressContext, TransportKind};

const TAG_A: &str = "aaaaaaaaaaaaaaaa";
const TAG_B: &str = "bbbbbbbbbbbbbbbb";
const TAG_C: &str = "cccccccccccccccc";
const TAG_D: &str = "dddddddddddddddd";
const CREATED: &str = "2026-12-08T00:00:00Z";
const LATER: &str = "2026-12-09T00:00:00Z";

fn key(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

fn public(seed: u8) -> [u8; 32] {
    key(seed).public_key().to_bytes()
}

fn peer(seed: u8) -> PeerID {
    PeerID::from_public_key(key(seed).public_key())
}

fn signer(key: &Ed25519Keypair) -> impl FnOnce(&[u8; 64]) -> Result<[u8; 64], Infallible> + '_ {
    |hash_data| Ok(key.sign(hash_data).to_bytes())
}

fn text(object: serde_json::Map<String, serde_json::Value>) -> String {
    serde_json::Value::Object(object).to_string()
}

/// A persona document by master `master`, listing each tag's document key.
fn listing(master: u8, devices: &[(&str, u8)]) -> PersonaDocument {
    let mut document = PersonaDocument::new(public(master));
    for (tag, seed) in devices {
        document = document.with_device(tag, public(*seed)).unwrap();
    }
    document
}

fn signed_listing(master: u8, devices: &[(&str, u8)], created: &str) -> String {
    let document = listing(master, devices);
    text(document.sign(created, signer(&key(master))).unwrap())
}

/// A device's document: its author and carrier keys under `mesh`, and its
/// memory address when `address` is given.
fn signed_device(
    listing: &PersonaDocument,
    (tag, document_key): (&str, u8),
    (author, carrier): ([u8; 32], [u8; 32]),
    address: Option<(&str, String)>,
) -> String {
    let mut document = DeviceDocument::new(listing, tag)
        .and_then(|document| document.with_key(Role::Author, "mesh", author))
        .and_then(|document| document.with_key(Role::Carrier, "mesh", carrier))
        .unwrap();
    if let Some((carrier, endpoint)) = address {
        let service = Service::new("Carrier", endpoint);
        document = document.with_service(carrier, "mesh", service).unwrap();
    }
    text(document.sign(CREATED, signer(&key(document_key))).unwrap())
}

/// The mesh: the dialler's device D, the persona's devices A and B, and X,
/// which no document lists.
struct Mesh {
    d: MemoryTransport,
    a: MemoryTransport,
    b: MemoryTransport,
    x: MemoryTransport,
}

fn mesh() -> Mesh {
    let nodes = MemoryTransport::mesh(&[peer(31), peer(11), peer(21), peer(41)]);
    let [d, a, b, x]: [MemoryTransport; 4] = nodes.try_into().ok().unwrap();
    Mesh { d, a, b, x }
}

const PERSONA: [(&str, u8); 2] = [(TAG_A, 2), (TAG_B, 3)];

/// What device D holds: the persona of A and B, with both device documents.
fn of_the_persona(mesh: &Mesh) -> Directory {
    let mut directory = Directory::new();
    directory
        .take_persona(&signed_listing(1, &PERSONA, CREATED))
        .unwrap();
    let listing = listing(1, &PERSONA);
    for (device, keys, transport) in [
        (PERSONA[0], (public(10), public(11)), &mesh.a),
        (PERSONA[1], (public(20), public(21)), &mesh.b),
    ] {
        let address = Some((CARRIER_NAME, transport.address()));
        let text = signed_device(&listing, device, keys, address);
        directory.take_device(&text).unwrap();
    }
    directory
}

/// What A and B hold: the dialler's persona, with device D.
fn of_the_dialler() -> Directory {
    let devices = [(TAG_D, 6)];
    let mut directory = Directory::new();
    directory
        .take_persona(&signed_listing(5, &devices, CREATED))
        .unwrap();
    let keys = (public(30), public(31));
    let text = signed_device(&listing(5, &devices), devices[0], keys, None);
    directory.take_device(&text).unwrap();
    directory
}

fn alpn() -> Alpn {
    Alpn::new("mere/directory-test/v1")
}

#[tokio::test]
async fn each_device_is_dialed_by_its_own_author_key_and_admits_the_dialler() {
    let mesh = mesh();
    let (persona, dialler) = (of_the_persona(&mesh), of_the_dialler());
    for (author, tag, device) in [(10, TAG_A, &mesh.a), (20, TAG_B, &mesh.b)] {
        let routed = route(&persona, &public(author)).expect("the author's device");
        assert_eq!(routed.tag, tag);
        assert_eq!(routed.persona, persona_uuid(&public(1)));
        assert_eq!(routed.carrier, device.local_peer_id());
        assert_eq!(routed.addresses.len(), 1);
        // The control: no address is taken until the dial.
        assert!(!mesh.d.knows_address(routed.carrier));

        let mut outbound = dial(&mesh.d, &routed, alpn()).await.expect("dial");
        assert!(mesh.d.knows_address(routed.carrier));
        outbound.stream.write_all(tag.as_bytes()).await.unwrap();
        let mut session = device.accept(alpn()).await.unwrap();
        let mut read = [0; 16];
        session.stream.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, tag.as_bytes(), "the right device answered");

        let admitted = admit(&dialler, &session).expect("the dialler's device");
        assert_eq!(admitted.tag, TAG_D);
        assert_eq!(admitted.persona, persona_uuid(&public(5)));
        assert_eq!(admitted.author, Some(public(30)));
    }
}

#[tokio::test]
async fn a_dropped_device_is_no_longer_dialed_and_its_session_is_refused() {
    let mesh = mesh();
    let mut persona = of_the_persona(&mesh);
    // The control: before the newer document, B's session is admitted.
    let peer_d = mesh.d.local_peer_id();
    mesh.b.connect(peer_d, alpn()).await.unwrap();
    let before = mesh.d.accept(alpn()).await.unwrap();
    assert_eq!(admit(&persona, &before).unwrap().tag, TAG_B);

    let only_a = signed_listing(1, &PERSONA[..1], LATER);
    persona.take_persona(&only_a).unwrap();
    assert_eq!(route(&persona, &public(20)), Err(Refused::Unlisted));
    mesh.b.connect(peer_d, alpn()).await.unwrap();
    let after = mesh.d.accept(alpn()).await.unwrap();
    assert_eq!(after.peer, Some(mesh.b.local_peer_id()));
    assert_eq!(admit(&persona, &after), Err(Refused::Unlisted));
    assert_eq!(admit(&persona, &before), Err(Refused::Unlisted));

    // Device A is still dialed and still admitted.
    let routed = route(&persona, &public(10)).unwrap();
    dial(&mesh.d, &routed, alpn()).await.expect("dial A");
    mesh.a.connect(peer_d, alpn()).await.unwrap();
    let session = mesh.d.accept(alpn()).await.unwrap();
    assert_eq!(admit(&persona, &session).unwrap().tag, TAG_A);
}

#[tokio::test]
async fn a_carrier_no_document_lists_is_refused_at_admission() {
    let mesh = mesh();
    let persona = of_the_persona(&mesh);
    mesh.x
        .connect(mesh.d.local_peer_id(), alpn())
        .await
        .unwrap();
    let session = mesh.d.accept(alpn()).await.unwrap();
    assert_eq!(session.peer, Some(mesh.x.local_peer_id()));
    assert_eq!(admit(&persona, &session), Err(Refused::Unlisted));
    // A session the transport authenticated nobody for is refused unread.
    let ingress = IngressContext::bare(TransportKind::Reticulum);
    let anonymous = AcceptedSession::new((), alpn(), None, ingress);
    assert_eq!(admit(&persona, &anonymous), Err(Refused::Unauthenticated));
    let named = admit_of(&persona, &persona_uuid(&public(1)), &anonymous);
    assert_eq!(named, Err(Refused::Unauthenticated));
}

#[tokio::test]
async fn a_key_two_personas_list_is_dialed_and_admitted_only_by_name() {
    let mesh = mesh();
    let mut persona = of_the_persona(&mesh);
    // Another persona lists device A's author and carrier keys as its own.
    let devices = [(TAG_C, 8)];
    persona
        .take_persona(&signed_listing(7, &devices, CREATED))
        .unwrap();
    let claim = (public(10), public(11));
    let text = signed_device(&listing(7, &devices), devices[0], claim, None);
    persona.take_device(&text).unwrap();

    mesh.a
        .connect(mesh.d.local_peer_id(), alpn())
        .await
        .unwrap();
    let session = mesh.d.accept(alpn()).await.unwrap();
    assert_eq!(route(&persona, &public(10)), Err(Refused::Contested));
    assert_eq!(admit(&persona, &session), Err(Refused::Contested));
    let first = persona_uuid(&public(1));
    assert_eq!(route_of(&persona, &first, &public(10)).unwrap().tag, TAG_A);
    assert_eq!(admit_of(&persona, &first, &session).unwrap().tag, TAG_A);
    // Device B, which nobody else claims, is untouched.
    assert_eq!(route(&persona, &public(20)).unwrap().tag, TAG_B);
}

#[tokio::test]
async fn an_address_naming_another_peer_stops_the_dial() {
    let mesh = mesh();
    let devices = [(TAG_A, 2)];
    let keys = (public(10), public(11));
    let published = |carrier: &'static str, endpoint: String| {
        let mut directory = Directory::new();
        directory
            .take_persona(&signed_listing(1, &devices, CREATED))
            .unwrap();
        let address = Some((carrier, endpoint));
        let text = signed_device(&listing(1, &devices), devices[0], keys, address);
        directory.take_device(&text).unwrap();
        route(&directory, &public(10)).unwrap()
    };
    // Device A's document gives device B's address.
    let wrong = published(CARRIER_NAME, mesh.b.address());
    assert!(dial(&mesh.d, &wrong, alpn()).await.is_err());
    assert!(!mesh.d.knows_address(wrong.carrier));
    // Another carrier's address is not this transport's to read.
    let other = published("iroh", "not a memory address".into());
    dial(&mesh.d, &other, alpn()).await.expect("dial");
    assert!(!mesh.d.knows_address(other.carrier));
    // The control: its own address is taken.
    let right = published(CARRIER_NAME, mesh.a.address());
    dial(&mesh.d, &right, alpn()).await.expect("dial");
    assert!(mesh.d.knows_address(right.carrier));
}

#[test]
fn an_author_with_no_carrier_key_is_not_routed() {
    let devices = [(TAG_A, 2)];
    let mut directory = Directory::new();
    directory
        .take_persona(&signed_listing(1, &devices, CREATED))
        .unwrap();
    let document = DeviceDocument::new(&listing(1, &devices), TAG_A)
        .and_then(|document| document.with_key(Role::Author, "mesh", public(10)))
        .unwrap();
    let signed = text(document.sign(CREATED, signer(&key(2))).unwrap());
    directory.take_device(&signed).unwrap();
    assert_eq!(route(&directory, &public(10)), Err(Refused::NoCarrier));
}

/// On live loopback iroh: the ticket a device published is all the dialler
/// has, and the dial reaches it.
#[cfg(feature = "iroh")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iroh_device_is_dialed_at_the_ticket_its_document_gives() {
    use std::time::Duration;

    use crate::IrohTransport;
    use crate::iroh_transport::CARRIER_NAME as IROH;

    let bind = async |seed: u8, alpns: Vec<Alpn>| {
        let builder = IrohTransport::builder(&key(seed)).alpns(alpns).loopback();
        builder.bind().await.expect("bind")
    };
    let device = bind(11, vec![alpn()]).await;
    let dialler = bind(31, Vec::new()).await;
    let devices = [(TAG_A, 2)];
    let keys = (public(10), public(11));
    let mut directory = Directory::new();
    directory
        .take_persona(&signed_listing(1, &devices, CREATED))
        .unwrap();

    // A ticket naming another peer stops the dial before any connect.
    let stray = Some((IROH, dialler.ticket().await.unwrap()));
    let text = signed_device(&listing(1, &devices), devices[0], keys, stray);
    let mut misled = directory.clone();
    misled.take_device(&text).unwrap();
    let wrong = route(&misled, &public(10)).unwrap();
    assert!(dial(&dialler, &wrong, alpn()).await.is_err());

    let ticket = Some((IROH, device.ticket().await.unwrap()));
    let text = signed_device(&listing(1, &devices), devices[0], keys, ticket);
    directory.take_device(&text).unwrap();
    let routed = route(&directory, &public(10)).unwrap();
    assert_eq!(routed.carrier, device.local_peer_id());
    let dialing = dial(&dialler, &routed, alpn());
    let mut outbound = tokio::time::timeout(Duration::from_secs(10), dialing)
        .await
        .expect("the dial took over ten seconds")
        .expect("dial by the published ticket");
    outbound.stream.write_all(b"t").await.unwrap();
    outbound.stream.flush().await.unwrap();
    let mut session = device.accept(alpn()).await.unwrap();
    assert_eq!(session.peer, Some(dialler.local_peer_id()));
    assert_eq!(session.stream.read_u8().await.unwrap(), b't');
    // The dialler is in no document the device holds.
    assert_eq!(admit(&directory, &session), Err(Refused::Unlisted));
}

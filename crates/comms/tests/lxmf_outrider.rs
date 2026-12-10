// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The LXMF adapter on two outrider carriers over an in-process interface pair: a
//! round trip with its delivery proofs, a sender heard only after its message
//! arrives, stamps asked and short, and a correspondent never heard.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use comms::lxmf_adapter::{
    LxmfAdapter, LxmfCarrier, LxmfDestination, LxmfHistory, MemoryLxmfHistory, OutriderCarrier,
    OutriderOptions,
};
use comms::{AdapterError, DeliveryStatus, Direction, Draft, MessageBody, ProtocolAdapter};
use outrider::{DeliveryAnnounce, LxmfPayload, delivery_destination, send_direct};
use retinue::endpoint::Endpoint;
use retinue::hash::AddressHash;
use retinue::identity::PrivateIdentity;
use retinue::network_stamp::NetworkStampPolicy;
use retinue::packet::PacketType;

struct Party {
    adapter: LxmfAdapter,
    carrier: Arc<OutriderCarrier>,
    history: Arc<MemoryLxmfHistory>,
    endpoint: Arc<Endpoint>,
    identity: PrivateIdentity,
}

impl Party {
    fn destination(&self) -> LxmfDestination {
        self.carrier.destination()
    }
}

fn endpoint(seed: u8) -> (Arc<Endpoint>, PrivateIdentity) {
    let identity = PrivateIdentity::from_secret_bytes(&[seed; 64]);
    let endpoint = Arc::new(Endpoint::with_network_stamp_policy(
        identity.clone(),
        NetworkStampPolicy::rns_1_6_0(),
    ));
    (endpoint, identity)
}

/// Start a carrier and its adapter on `endpoint`, recording what it receives.
fn party(endpoint: Arc<Endpoint>, identity: PrivateIdentity, options: OutriderOptions) -> Party {
    let carrier =
        Arc::new(OutriderCarrier::start(Arc::clone(&endpoint), identity.clone(), options).unwrap());
    let history = Arc::new(MemoryLxmfHistory::new());
    let adapter = LxmfAdapter::new(carrier.clone(), history.clone());
    tokio::spawn({
        let adapter = adapter.clone();
        async move { adapter.serve().await }
    });
    Party {
        adapter,
        carrier,
        history,
        endpoint,
        identity,
    }
}

fn named(name: &str) -> OutriderOptions {
    OutriderOptions {
        display_name: Some(name.to_owned()),
        announce_wait: Duration::from_secs(5),
        ..OutriderOptions::default()
    }
}

/// Carry packets both ways, holding back `quiet`'s announces until `heard` is set.
fn connect(a: &Endpoint, b: &Endpoint, quiet: Option<(AddressHash, Arc<AtomicBool>)>) {
    let (mut a_out, a_sink) = a.attach_interface().split();
    let (mut b_out, b_sink) = b.attach_interface().split();
    tokio::spawn(async move {
        while let Some(packet) = a_out.recv().await {
            let muted = quiet.as_ref().is_some_and(|(from, heard)| {
                packet.packet_type == PacketType::Announce
                    && packet.destination == *from
                    && !heard.load(Ordering::SeqCst)
            });
            if !muted && !b_sink.deliver(packet) {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(packet) = b_out.recv().await {
            if !a_sink.deliver(packet) {
                break;
            }
        }
    });
}

fn draft(to: &LxmfDestination, subject: Option<&str>, body: &str) -> Draft {
    let mut draft = Draft::reply_to(LxmfAdapter::conversation_id(to));
    draft.subject = subject.map(str::to_owned);
    draft.body = body.to_owned();
    draft
}

/// Wait until `party` has heard `other` announce. A send that has to ask for its
/// correspondent's path can see that path's answer close its receipt unproved
/// (layer_map plan, Findings, step 8), so the round trip starts once both have heard.
async fn hear(party: &Party, other: &Party) {
    let other = other.destination();
    tokio::time::timeout(Duration::from_secs(5), async {
        while party.carrier.display_name(&other).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the announce is heard");
}

/// Wait until `party` holds `count` messages from `from`.
async fn wait_for(party: &Party, from: &LxmfDestination, count: usize) -> Vec<comms::Message> {
    let conversation = LxmfAdapter::conversation_id(from);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(messages) = party.adapter.messages(&conversation).await
                && messages.len() >= count
            {
                return messages;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the message arrives")
}

#[tokio::test]
async fn a_message_round_trips_between_two_carriers_with_its_proofs() {
    let (ada_endpoint, ada_identity) = endpoint(0x41);
    let (bo_endpoint, bo_identity) = endpoint(0x42);
    connect(&ada_endpoint, &bo_endpoint, None);
    let ada = party(ada_endpoint, ada_identity, named("Ada"));
    let bo = party(bo_endpoint, bo_identity, named("Bo"));
    hear(&ada, &bo).await;
    hear(&bo, &ada).await;

    let sent = ada
        .adapter
        .send(&draft(&bo.destination(), Some("Hello"), "from Ada"))
        .await
        .unwrap();
    let to_bo = LxmfAdapter::conversation_id(&bo.destination());
    assert_eq!(
        ada.adapter.delivery_status(&to_bo, &sent).await,
        Ok(DeliveryStatus::ProtocolAcknowledged)
    );

    let at_bo = wait_for(&bo, &ada.destination(), 1).await;
    assert_eq!(at_bo[0].id, sent);
    assert_eq!(at_bo[0].direction, Direction::Incoming);
    assert_eq!(at_bo[0].subject.as_deref(), Some("Hello"));
    assert_eq!(at_bo[0].body, MessageBody::PlainText("from Ada".into()));
    assert_eq!(at_bo[0].author.display_name.as_deref(), Some("Ada"));
    let from_ada = LxmfAdapter::conversation_id(&ada.destination());
    assert_eq!(
        bo.adapter.delivery_status(&from_ada, &sent).await,
        Ok(DeliveryStatus::ReceivedDirect)
    );
    let conversations = bo.adapter.conversations().await.unwrap();
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0].title, "Ada");

    // The signed object each side keeps is the same object.
    let packed = |party: &Party| party.history.records().unwrap()[0].packed.clone();
    assert_eq!(packed(&ada), packed(&bo));

    let reply = bo
        .adapter
        .send(&draft(&ada.destination(), None, "from Bo"))
        .await
        .unwrap();
    assert_eq!(
        bo.adapter.delivery_status(&from_ada, &reply).await,
        Ok(DeliveryStatus::ProtocolAcknowledged)
    );
    let at_ada = wait_for(&ada, &bo.destination(), 2).await;
    assert_eq!(at_ada[0].direction, Direction::Outgoing);
    assert_eq!(at_ada[1].direction, Direction::Incoming);
    assert_eq!(at_ada[1].id, reply);
    assert_eq!(at_ada[1].subject, None);
}

#[tokio::test]
async fn a_message_from_a_sender_not_yet_heard_is_shown_once_it_announces() {
    let (ada_endpoint, ada_identity) = endpoint(0x43);
    let (bo_endpoint, bo_identity) = endpoint(0x44);
    let quiet = delivery_destination(ada_identity.public());
    let heard = Arc::new(AtomicBool::new(false));
    connect(
        &ada_endpoint,
        &bo_endpoint,
        Some((quiet, Arc::clone(&heard))),
    );
    let ada = party(ada_endpoint, ada_identity, named("Ada"));
    let bo = party(bo_endpoint, bo_identity, named("Bo"));
    hear(&ada, &bo).await;

    let sent = ada
        .adapter
        .send(&draft(&bo.destination(), None, "before my announce"))
        .await
        .unwrap();
    // Proved on arrival, as stock proves, though Bo cannot yet verify it.
    let to_bo = LxmfAdapter::conversation_id(&bo.destination());
    assert_eq!(
        ada.adapter.delivery_status(&to_bo, &sent).await,
        Ok(DeliveryStatus::ProtocolAcknowledged)
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(bo.history.records().unwrap().is_empty());

    heard.store(true, Ordering::SeqCst);
    ada.carrier.announce().unwrap();
    let at_bo = wait_for(&bo, &ada.destination(), 1).await;
    assert_eq!(at_bo[0].id, sent);
    assert_eq!(bo.history.records().unwrap().len(), 1);
}

#[tokio::test]
async fn a_stamp_the_recipient_asks_is_minted_and_a_message_without_it_is_dropped() {
    let (ada_endpoint, ada_identity) = endpoint(0x45);
    let (bo_endpoint, bo_identity) = endpoint(0x46);
    connect(&ada_endpoint, &bo_endpoint, None);
    let ada = party(ada_endpoint, ada_identity, named("Ada"));
    let bo = party(
        bo_endpoint,
        bo_identity,
        OutriderOptions {
            stamp_cost: Some(6.0),
            ..named("Bo")
        },
    );
    hear(&ada, &bo).await;
    hear(&bo, &ada).await;

    let stamped = ada
        .adapter
        .send(&draft(&bo.destination(), None, "with work"))
        .await
        .unwrap();
    assert_eq!(wait_for(&bo, &ada.destination(), 1).await[0].id, stamped);

    // A sender that read Bo's announce as asking nothing sends no stamp. Bo proves the
    // packet, as stock does, and then drops it.
    let bo_address = AddressHash::from_bytes(bo.destination());
    let peer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(identity) = ada.endpoint.resolve(bo_address) {
                return identity;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let unstamped = retinue::endpoint::PeerAnnounce {
        destination: bo_address,
        identity: peer,
        app_data: DeliveryAnnounce::named(b"Bo".to_vec()).encode().unwrap(),
        interface: ada.endpoint.interface_ids()[0],
        hops: 1,
        transport: None,
        sequence: 0,
    };
    let payload = LxmfPayload::text(1_765_000_000.0, b"", b"without work".to_vec());
    let receipt = send_direct(&ada.endpoint, &ada.identity, &unstamped, &payload)
        .await
        .unwrap();
    assert!(receipt.delivered);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(bo.history.records().unwrap().len(), 1);

    // A sender whose budget cannot meet a cost fails the send and records nothing.
    let (cy_endpoint, cy_identity) = endpoint(0x47);
    let (dee_endpoint, dee_identity) = endpoint(0x49);
    connect(&cy_endpoint, &dee_endpoint, None);
    let cy = party(
        cy_endpoint,
        cy_identity,
        OutriderOptions {
            stamp_attempts: 1,
            ..named("Cy")
        },
    );
    let dee = party(
        dee_endpoint,
        dee_identity,
        OutriderOptions {
            stamp_cost: Some(16.0),
            ..named("Dee")
        },
    );
    let result = cy
        .adapter
        .send(&draft(&dee.destination(), None, "too little work"))
        .await;
    assert!(
        matches!(result, Err(AdapterError::Backend(_))),
        "{result:?}"
    );
    assert!(cy.history.records().unwrap().is_empty());
    assert!(dee.history.records().unwrap().is_empty());
}

#[tokio::test]
async fn a_send_to_a_correspondent_never_heard_fails_and_records_nothing() {
    let (ada_endpoint, ada_identity) = endpoint(0x48);
    let ada = party(
        ada_endpoint,
        ada_identity,
        OutriderOptions {
            announce_wait: Duration::from_millis(500),
            ..named("Ada")
        },
    );
    let result = ada.adapter.send(&draft(&[0x5a; 16], None, "anyone?")).await;
    assert!(
        matches!(result, Err(AdapterError::Backend(_))),
        "{result:?}"
    );
    assert!(ada.history.records().unwrap().is_empty());
    assert_eq!(ada.adapter.conversations().await, Ok(Vec::new()));
}

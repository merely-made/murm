// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One space host over several carriers (layer_map, phase Legs).
//!
//! A host proves one key on every carrier and refuses to build on two. It
//! dials a peer on a carrier that holds a route to it, and a peer it reaches
//! on two carriers holds one session, on the carrier the dialling end's
//! [`CarrierPreference`] picks from what each carrier reports of itself.
//! iroh and Reticulum over TCP report neither a rate nor whether they are
//! metered, so the preference tests wrap them in a carrier that does.

#![cfg(feature = "reticulum")]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use murm_sync::sync_lane::space_sync_alpn;
use murm_sync::{CarrierPreference, JoinedSpace, PeerList, SpaceHost, SpaceHostError, SpacePeer};
use p2panda_core::{SigningKey, Topic};
use transport::memory::MemoryTransport;
use transport::retinue::endpoint::Endpoint;
use transport::retinue::identity::PrivateIdentity;
use transport::security::NativeSecured;
use transport::{
    AcceptedSession, Alpn, IngressContext, IrohTransport, NetworkStampPolicy, OutboundSession,
    PeerID, RateClass, ReticulumInterface, ReticulumTransport, Transport, TransportError,
    TransportKind,
};

use support::*;

/// A carrier that reports a rate class and whether it is metered, as one on
/// a cellular or packet link would, and passes everything else through.
struct Reports<T> {
    inner: Arc<T>,
    rate: RateClass,
    metered: bool,
}

impl<T> Reports<T> {
    fn facts(&self, context: IngressContext) -> IngressContext {
        context.with_rate(self.rate).with_metered(self.metered)
    }
}

impl<T: Transport> Transport for Reports<T> {
    type Stream = T::Stream;

    fn local_peer_id(&self) -> PeerID {
        self.inner.local_peer_id()
    }

    fn carrier_context(&self) -> IngressContext {
        self.facts(self.inner.carrier_context())
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        self.inner.holds_route(peer)
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<T::Stream, TransportError> {
        self.inner.connect(peer, alpn).await
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<OutboundSession<T::Stream>, TransportError> {
        let mut outbound = self.inner.connect_session(peer, alpn).await?;
        outbound.context = self.facts(outbound.context);
        Ok(outbound)
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<T::Stream>, TransportError> {
        let mut accepted = self.inner.accept(alpn).await?;
        accepted.ingress = self.facts(accepted.ingress);
        Ok(accepted)
    }
}

async fn hub(port: u16) -> Endpoint {
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[port as u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    hub
}

async fn iroh(seed: u8) -> Arc<IrohTransport> {
    Arc::new(
        IrohTransport::builder(&key(seed))
            .loopback()
            .alpns(vec![space_sync_alpn()])
            .bind()
            .await
            .expect("bind iroh"),
    )
}

async fn reticulum(seed: u8, port: u16, connect: Duration) -> Arc<ReticulumTransport> {
    Arc::new(
        ReticulumTransport::builder(&key(seed))
            .network_stamps(NetworkStampPolicy::rns_1_6_0())
            .alpns(vec![space_sync_alpn()])
            .interfaces(vec![ReticulumInterface::TcpClient {
                addr: format!("127.0.0.1:{port}").parse().unwrap(),
            }])
            .announce_interval(Duration::from_secs(1))
            .connect_timeout(connect)
            .bind()
            .await
            .expect("bind reticulum"),
    )
}

/// One member on iroh and Reticulum, both bound to its key: iroh reports
/// itself metered broadband, Reticulum unmetered and constrained.
struct Member {
    iroh: Arc<IrohTransport>,
    reticulum: Arc<ReticulumTransport>,
    host: SpaceHost,
}

impl Member {
    async fn new(seed: u8, port: u16, preference: CarrierPreference) -> Self {
        let iroh = iroh(seed).await;
        let reticulum = reticulum(seed, port, Duration::from_secs(30)).await;
        let host = SpaceHost::builder()
            .native(Arc::new(Reports {
                inner: Arc::clone(&iroh),
                rate: RateClass::Broadband,
                metered: true,
            }))
            .noise(
                Arc::new(Reports {
                    inner: Arc::clone(&reticulum),
                    rate: RateClass::Constrained,
                    metered: false,
                }),
                key(seed),
            )
            .preference(preference)
            .build()
            .expect("one key on both carriers");
        Self {
            iroh,
            reticulum,
            host,
        }
    }

    fn id(&self) -> PeerID {
        self.host.local_peer_id()
    }

    /// Learn `other` on both carriers: its iroh address now, its Reticulum
    /// announce once it comes.
    async fn learn(&self, other: &Member) {
        let addr = other.iroh.endpoint_addr().await.unwrap();
        self.iroh.add_peer(addr).await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while self.reticulum.holds_route(other.id()) != Some(true) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("an announce names the other member");
    }
}

/// Join one space on each host, `sources[i]` naming whom host `i` dials.
/// Returns the joined spaces once every side holds the five operations
/// written before joining.
async fn join_all(
    hosts: &[&SpaceHost],
    sources: &[PeerList],
    lane: &[u8],
) -> (
    Vec<JoinedSpace<()>>,
    Vec<Peer>,
    SigningKey,
    Option<p2panda_core::Hash>,
) {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let peers: Vec<Peer> = hosts
        .iter()
        .map(|_| Peer::new(&topic, &[&ada, &bea]))
        .collect();
    let head = peers[0].author(&ada, 3).await;
    peers[peers.len() - 1].author(&bea, 2).await;
    let mut joined = Vec::new();
    for ((host, source), peer) in hosts.iter().zip(sources).zip(&peers) {
        let space = JoinedSpace::<()>::join::<_, u64, _, _>(
            host,
            source,
            lane,
            peer.store.clone(),
            topic,
            accept(peer),
        )
        .await
        .expect("join");
        joined.push(space);
    }
    wait_for(&peers.iter().collect::<Vec<_>>(), 5, "catch-up").await;
    (joined, peers, ada, head)
}

fn listing(peers: &[PeerID]) -> PeerList {
    let list = PeerList::new();
    for peer in peers {
        list.add(SpacePeer::new(*peer));
    }
    list
}

/// The kind of carrier `space`'s one session with `peer` runs on.
fn carrier_of(space: &JoinedSpace<()>, peer: PeerID) -> TransportKind {
    let sessions = space.sessions();
    assert_eq!(sessions.len(), 1, "one session: {sessions:?}");
    assert_eq!(sessions[0].0, peer);
    sessions[0].1.transport
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_given_two_keys_refuses_to_build() {
    let (one, two) = (id_of(&key(91)), id_of(&key(92)));
    let (left, right) = MemoryTransport::pair(one, two);
    let (left, right) = (Arc::new(left), Arc::new(right));
    let refused = SpaceHost::builder()
        .noise(Arc::clone(&left), key(91))
        .noise(Arc::clone(&right), key(92))
        .build();
    assert_eq!(
        refused.unwrap_err(),
        SpaceHostError::KeysDiffer {
            first: one.to_bytes(),
            other: two.to_bytes()
        }
    );
    // A native carrier proves its own key; a Noise carrier the key it is
    // given, whatever key the carrier itself is bound to.
    let iroh = iroh(93).await;
    let refused = SpaceHost::builder()
        .native(Arc::clone(&iroh))
        .noise(Arc::clone(&left), key(94))
        .build();
    assert!(matches!(refused, Err(SpaceHostError::KeysDiffer { .. })));
    let host = SpaceHost::builder()
        .native(iroh)
        .noise(left, key(93))
        .build()
        .expect("one key on both, the memory carrier bound to another");
    assert_eq!(host.local_peer_id(), id_of(&key(93)));
    assert_eq!(
        SpaceHost::builder().build().unwrap_err(),
        SpaceHostError::NoCarrier
    );
    let _: fn(Arc<Reports<IrohTransport>>) -> SpaceHost = SpaceHost::native;
    fn native_secured<S: NativeSecured>() {}
    native_secured::<<Reports<IrohTransport> as Transport>::Stream>();
}

/// Bo on both carriers dials Ada, who is on iroh alone, and Cyd, who is on
/// Reticulum alone. Bo's Reticulum reports itself unmetered, so the default
/// preference tries it first. For Ada, whom Reticulum has never heard, it
/// says it holds no route, and Bo dials iroh at once instead of waiting out
/// Reticulum's connect timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_dials_each_peer_on_a_carrier_that_holds_a_route_to_it() {
    let port = 47_898;
    let _hub = hub(port).await;
    let connect = Duration::from_secs(60);
    let (ada, bo_iroh) = (iroh(86).await, iroh(87).await);
    let (bo_reticulum, cyd) = (
        reticulum(87, port, connect).await,
        reticulum(88, port, connect).await,
    );
    bo_iroh
        .add_peer(ada.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let (ada_id, cyd_id) = (ada.local_peer_id(), cyd.local_peer_id());
    assert_eq!(bo_reticulum.holds_route(ada_id), Some(false));
    let bo = SpaceHost::builder()
        .native(bo_iroh)
        .noise(
            Arc::new(Reports {
                inner: Arc::clone(&bo_reticulum),
                rate: RateClass::Narrowband,
                metered: false,
            }),
            key(87),
        )
        .build()
        .expect("one key on both carriers");
    let hosts = [
        &SpaceHost::native(ada),
        &bo,
        &SpaceHost::noise(cyd, key(88)),
    ];
    let sources = [listing(&[]), listing(&[ada_id, cyd_id]), listing(&[])];
    let started = Instant::now();
    let (joined, peers, _, _) = join_all(&hosts, &sources, b"murm/test/space-legs/route").await;
    assert!(
        started.elapsed() < connect / 2,
        "no dial waited on a carrier with no route: {:?}",
        started.elapsed()
    );
    let mut on = joined[1].sessions();
    on.sort_by_key(|(peer, _)| *peer == cyd_id);
    let kinds: Vec<_> = on
        .iter()
        .map(|(peer, context)| (*peer, context.transport))
        .collect();
    assert_eq!(
        kinds,
        [
            (ada_id, TransportKind::Iroh),
            (cyd_id, TransportKind::Reticulum)
        ]
    );
    drop(peers);
    for space in joined {
        space.leave_and_wait().await.unwrap();
    }
}

/// Ada dials Bo, whom she reaches on both carriers. Under the default she
/// takes Reticulum, which reports itself unmetered; once she switches to
/// fastest first, the next space she joins dials iroh, and the first
/// session stays where it is. Each end sees one session, on the same
/// carrier.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_doubly_reachable_peer_holds_one_session_on_the_carrier_the_preference_picks() {
    let port = 47_899;
    let _hub = hub(port).await;
    let ada = Member::new(84, port, CarrierPreference::default()).await;
    let bo = Member::new(85, port, CarrierPreference::FastestFirst).await;
    ada.learn(&bo).await;
    let sources = [listing(&[bo.id()]), listing(&[])];

    let (first, peers, author, head) =
        join_all(&[&ada.host, &bo.host], &sources, b"murm/test/space-legs/a").await;
    assert_eq!(carrier_of(&first[0], bo.id()), TransportKind::Reticulum);
    assert_eq!(carrier_of(&first[1], ada.id()), TransportKind::Reticulum);
    let late = peers[0].write(&author, 3, head).await;
    first[0].publish(late).unwrap();
    wait_for(&peers.iter().collect::<Vec<_>>(), 6, "live on Reticulum").await;

    ada.host.set_preference(CarrierPreference::FastestFirst);
    let (second, _, _, _) =
        join_all(&[&ada.host, &bo.host], &sources, b"murm/test/space-legs/b").await;
    assert_eq!(carrier_of(&second[0], bo.id()), TransportKind::Iroh);
    assert_eq!(carrier_of(&second[1], ada.id()), TransportKind::Iroh);
    assert_eq!(carrier_of(&first[0], bo.id()), TransportKind::Reticulum);
    for space in first.into_iter().chain(second) {
        space.leave_and_wait().await.unwrap();
    }
}

/// Ada and Bo list each other and reach each other on both carriers, and
/// their preferences differ: Ada's picks Reticulum, Bo's iroh. Both dial.
/// The tie-break keeps the session the smaller id dialled, on the carrier
/// that end picked, and both ends hold that one session past the redial
/// interval and stay live on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_that_dial_each_other_on_two_carriers_keep_one_session() {
    let port = 47_900;
    let _hub = hub(port).await;
    // Ada's id is the smaller, so her dial on Reticulum should survive Bo's
    // on iroh, though iroh's session forms sooner.
    let ada = Member::new(90, port, CarrierPreference::UnmeteredFirst).await;
    let bo = Member::new(89, port, CarrierPreference::FastestFirst).await;
    assert!(ada.id().to_bytes() < bo.id().to_bytes());
    ada.learn(&bo).await;
    bo.learn(&ada).await;
    let sources = [listing(&[bo.id()]), listing(&[ada.id()])];
    let (joined, peers, author, head) = join_all(
        &[&ada.host, &bo.host],
        &sources,
        b"murm/test/space-legs/both",
    )
    .await;
    // Past the redial interval: a losing session that kept redialing would
    // churn here.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let kept = TransportKind::Reticulum;
    assert_eq!(carrier_of(&joined[0], bo.id()), kept);
    assert_eq!(carrier_of(&joined[1], ada.id()), kept);
    let late = peers[0].write(&author, 3, head).await;
    joined[0].publish(late).unwrap();
    wait_for(
        &peers.iter().collect::<Vec<_>>(),
        6,
        "live after the tie-break",
    )
    .await;
    assert_eq!(carrier_of(&joined[0], bo.id()), kept);
    for space in joined {
        space.leave_and_wait().await.unwrap();
    }
}

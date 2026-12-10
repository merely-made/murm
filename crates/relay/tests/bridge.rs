// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! A live stream across carriers (layer_map, phase Relay): Ada on iroh
//! alone, Bo on iroh and Reticulum, Cyd on Reticulum alone (over TCP). Bo's
//! relay takes Ada's stream on its iroh leg, on iroh's own proof, and dials
//! Cyd on its Reticulum leg with Noise inside the link; Ada and Cyd then run
//! Noise end to end through it.

#![cfg(feature = "reticulum")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use murm_relay::{
    RECIPIENT_PROTOCOL, RELAY_PROTOCOL, RelayChannel, RelayError, RelayLeg, RelayLegs,
    RelayRequest, RelayService, RelayTarget,
};
use notochord::RevocationLedger;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use transport::retinue::endpoint::Endpoint;
use transport::retinue::identity::PrivateIdentity;
use transport::{
    IrohTransport, NetworkStampPolicy, Resolution, ReticulumInterface, ReticulumTransport,
    Transport, TransportKind,
};

use support::*;

const ADA: u8 = 4;
const BO: u8 = 2;
const CYD: u8 = 8;

async fn reticulum(seed: u8, port: u16, serves: bool) -> Arc<ReticulumTransport> {
    let alpns = if serves {
        vec![alpn(RECIPIENT_PROTOCOL)]
    } else {
        vec![]
    };
    Arc::new(
        ReticulumTransport::builder(identity(seed).master_keypair())
            .network_stamps(NetworkStampPolicy::rns_1_6_0())
            .alpns(alpns)
            .interfaces(vec![ReticulumInterface::TcpClient {
                addr: format!("127.0.0.1:{port}").parse().unwrap(),
            }])
            .announce_interval(Duration::from_secs(1))
            .connect_timeout(Duration::from_secs(25))
            .bind()
            .await
            .expect("bind reticulum"),
    )
}

async fn iroh(seed: u8, serves: bool) -> Arc<IrohTransport> {
    let alpns = if serves {
        vec![alpn(RELAY_PROTOCOL)]
    } else {
        vec![]
    };
    Arc::new(
        IrohTransport::builder(identity(seed).master_keypair())
            .loopback()
            .alpns(alpns)
            .bind()
            .await
            .expect("bind iroh"),
    )
}

/// Serve one flow on Bo's iroh leg, granting Ada her route.
fn serve_one(
    carrier: Arc<IrohTransport>,
    service: Arc<RelayService<IrohTransport, ReticulumTransport>>,
) -> JoinHandle<Result<(), RelayError>> {
    tokio::spawn(async move {
        let policy = policy(true);
        let provider = identity(BO);
        let ledger = RevocationLedger::default();
        let accepted = carrier.accept(alpn(RELAY_PROTOCOL)).await.unwrap();
        service
            .serve(
                accepted,
                admission(&policy, &ledger),
                credentials(&provider),
                |principal, request| {
                    (principal.subject == root(ADA) && request.target == TARGET).then(grant)
                },
            )
            .await
    })
}

/// Cyd takes one relayed session on Reticulum, with Noise inside the link,
/// reports what it saw of it, and echoes what Ada sends end to end.
fn recipient(cyd: Arc<ReticulumTransport>) -> (JoinHandle<()>, oneshot::Receiver<Seen>) {
    let (seen, saw) = oneshot::channel();
    let task = tokio::spawn(async move {
        let accepted = cyd.accept(alpn(RECIPIENT_PROTOCOL)).await.unwrap();
        let (transport, resolution, carrier_peer_proved) = (
            accepted.ingress.transport,
            accepted.ingress.resolution,
            accepted.peer.is_some(),
        );
        let policy = policy(false);
        let ledger = RevocationLedger::default();
        // Cyd's carrier proves no peer, so its leg runs Noise as Cyd's key.
        let leg = RelayLeg::noise(cyd, identity(CYD).master_keypair().clone());
        let (outer, principal) = RelayChannel::new(RECIPIENT_PROTOCOL, 2, setup())
            .accept_on(&leg, accepted, admission(&policy, &ledger))
            .await
            .expect("Cyd admits Bo's relay leg");
        let _ = seen.send(Seen {
            transport,
            resolution,
            carrier_peer_proved,
            subject: principal.subject,
        });
        echo(outer, CYD, ADA).await;
    });
    (task, saw)
}

/// What Cyd saw of the session Bo's relay opened to it.
struct Seen {
    transport: TransportKind,
    resolution: Option<Resolution>,
    carrier_peer_proved: bool,
    subject: [u8; 32],
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_stream_bridges_an_iroh_host_and_a_reticulum_host_through_one_holding_both() {
    let port = 47_921;
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[12u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    timeout(Duration::from_secs(120), async {
        let ada = iroh(ADA, false).await;
        let bo_iroh = iroh(BO, true).await;
        let bo_reticulum = reticulum(BO, port, false).await;
        let cyd = reticulum(CYD, port, true).await;
        // Bo's two carriers were built from Bo's key, so they share its id;
        // Ada holds no Reticulum and Cyd no iroh.
        assert_eq!(bo_iroh.local_peer_id(), bo_reticulum.local_peer_id());
        ada.add_peer(bo_iroh.endpoint_addr().await.unwrap())
            .await
            .unwrap();
        let cyd_peer = bo_reticulum.add_route(&cyd.route()).unwrap();
        assert_eq!(cyd_peer, cyd.local_peer_id());
        // Each leg's peers learn Bo's address: iroh's endpoint, and on
        // Reticulum over TCP, possibly the far end of a TCP connection. So
        // the legs pass the relay's rule as the owner left it.
        for reported in [
            bo_iroh.carrier_context().resolution,
            bo_reticulum.carrier_context().resolution,
        ] {
            assert_eq!(reported, Some(Resolution::NetworkAddress));
        }

        let device = budget();
        let service = Arc::new(
            RelayService::bridge(
                POOL,
                vec![RelayTarget {
                    id: TARGET,
                    peer: cyd_peer,
                }],
                RelayLegs::new(
                    RelayLeg::native(Arc::clone(&bo_iroh)),
                    RelayLeg::noise(
                        Arc::clone(&bo_reticulum),
                        identity(BO).master_keypair().clone(),
                    ),
                ),
                device.clone(),
                flow(),
                setup(),
            )
            .expect("an iroh leg and a Reticulum leg build"),
        );
        let relay = serve_one(Arc::clone(&bo_iroh), Arc::clone(&service));
        let (recipient, saw) = recipient(Arc::clone(&cyd));

        let outer = RelayChannel::new(RELAY_PROTOCOL, 2, setup())
            .open(
                &ada,
                bo_iroh.local_peer_id(),
                credentials(&identity(ADA)),
                RelayRequest {
                    pool: POOL,
                    target: TARGET,
                },
            )
            .await
            .expect("Bo's relay takes Ada's route");
        let seen = saw.await.unwrap();
        assert_eq!(seen.transport, TransportKind::Reticulum);
        assert_eq!(seen.resolution, Some(Resolution::NetworkAddress));
        assert!(!seen.carrier_peer_proved, "Reticulum proves no peer");
        assert_eq!(seen.subject, root(BO), "Cyd admits Bo, the relay");

        // Ada and Cyd prove each other end to end; Bo forwards ciphertext.
        let mut stream = inner_initiator(outer, ADA, CYD).await;
        round_trip(&mut stream, b"from iroh to Reticulum and back").await;
        round_trip(&mut stream, &[7u8; 3000]).await;
        assert!(device.stats().charged_bytes > 6000);
        assert_eq!(device.stats().active, 1);

        // Ada closes her side; Cyd's echo closes its own, and the flow ends.
        stream.shutdown().await.unwrap();
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        let ended = relay.await.unwrap();
        assert!(
            ended.is_ok(),
            "the flow ends when both sides close: {ended:?}"
        );
        recipient.await.unwrap();
        assert_eq!(device.stats().active, 0);
        assert_eq!(device.stats().pending_setups, 0);
    })
    .await
    .expect("the bridge carries the stream in time");
    drop(hub);
}

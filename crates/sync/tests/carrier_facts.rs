#![cfg(feature = "reticulum")]

mod support;

use std::time::Duration;

use murm_sync::sync_lane::SyncLaneError;
use murm_sync::{StreamSyncError, StreamSyncLimits, StreamSyncOutcome};
use transport::retinue::endpoint::{InterfaceSink, OutboundPackets};
use transport::retinue::lossy::LossModel;
use transport::{
    Alpn, IngressContext, IrohTransport, RateClass, ReticulumInterface, ReticulumTransport,
    Transport,
};

use support::*;

async fn catch_up<T: Transport>(server: &T, client: &T) -> (IngressContext, StreamSyncLimits) {
    let (left, right) = halves().await;
    let alpn = Alpn::new(PROTOCOL);
    let (dialer_key, server_key) = (key(41), key(42));
    let (server_lane, dial_lane) = (lane(), lane());

    let serving = async {
        let accepted = server.accept(alpn.clone()).await.expect("accept");
        let ingress = accepted.ingress;
        let bounds = server_lane.limits_for(&ingress).expect("derived bounds");
        let served = server_lane
            .serve_noise_accepted(&server_key, accepted, |_| true, right.session())
            .await;
        (ingress, bounds, served)
    };
    let dialing = dial_lane.dial_noise(
        client,
        server.local_peer_id(),
        &dialer_key,
        id_of(&server_key),
        left.session(),
    );
    finish(&left, &right, serving, dialing).await
}

async fn catch_up_iroh(
    server: &IrohTransport,
    client: &IrohTransport,
) -> (IngressContext, StreamSyncLimits) {
    let (left, right) = halves().await;
    let alpn = Alpn::new(PROTOCOL);
    let (server_lane, dial_lane) = (lane(), lane());

    let serving = async {
        let accepted = server.accept(alpn.clone()).await.expect("accept");
        let ingress = accepted.ingress;
        let bounds = server_lane.limits_for(&ingress).expect("derived bounds");
        let served = server_lane
            .serve_native(accepted, |_| true, right.session())
            .await;
        (ingress, bounds, served)
    };
    let dialing = dial_lane.dial_native(client, server.local_peer_id(), left.session());
    finish(&left, &right, serving, dialing).await
}

async fn finish(
    left: &Peer,
    right: &Peer,
    serving: impl Future<Output = (IngressContext, StreamSyncLimits, Lane)>,
    dialing: impl Future<Output = Lane>,
) -> (IngressContext, StreamSyncLimits) {
    let ((ingress, bounds, served), dialed) =
        tokio::time::timeout(Duration::from_secs(120), async {
            tokio::join!(serving, dialing)
        })
        .await
        .expect("catch-up timed out");
    assert_eq!((done(dialed).accepted, done(served).accepted), (2, 3));
    converged(left, right).await;
    (ingress, bounds)
}

type Lane = Result<StreamSyncOutcome, SyncLaneError>;

async fn iroh_pair() -> (IrohTransport, IrohTransport) {
    let alpn = Alpn::new(PROTOCOL);
    let build = |seed: u8| {
        let alpn = alpn.clone();
        async move {
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .alpns(vec![alpn])
                .bind()
                .await
                .expect("bind iroh")
        }
    };
    let (server, client) = (build(51).await, build(52).await);
    let (server_addr, client_addr) = (
        server.endpoint_addr().await.unwrap(),
        client.endpoint_addr().await.unwrap(),
    );
    client.add_peer(server_addr).await.unwrap();
    server.add_peer(client_addr).await.unwrap();
    (server, client)
}

async fn reticulum(
    seed: u8,
    interfaces: Vec<ReticulumInterface>,
    reliable: bool,
) -> ReticulumTransport {
    ReticulumTransport::builder(&key(seed))
        .network_stamps(transport::NetworkStampPolicy::rns_1_6_0())
        .alpns(vec![Alpn::new(PROTOCOL)])
        .interfaces(interfaces)
        .reliable_links(reliable)
        .announce_interval(Duration::from_millis(500))
        .connect_timeout(Duration::from_secs(30))
        .bind()
        .await
        .expect("bind reticulum")
}

async fn reticulum_tcp_pair(port: u16) -> (ReticulumTransport, ReticulumTransport) {
    let addr = format!("127.0.0.1:{port}").parse().unwrap();
    let server = reticulum(
        61,
        vec![ReticulumInterface::TcpServer { bind: addr }],
        false,
    )
    .await;
    let client = reticulum(62, vec![ReticulumInterface::TcpClient { addr }], false).await;
    (server, client)
}

async fn reticulum_packet_pair(
    reliable: bool,
    model: impl Fn(u64) -> LossModel,
) -> (ReticulumTransport, ReticulumTransport) {
    let server = reticulum(71, Vec::new(), reliable).await;
    let client = reticulum(72, Vec::new(), reliable).await;
    let (server_out, server_sink) = server.attach_packet_interface().split();
    let (client_out, client_sink) = client.attach_packet_interface().split();
    tokio::spawn(pump(server_out, client_sink, model(1)));
    tokio::spawn(pump(client_out, server_sink, model(2)));
    server.announce_now();
    client.announce_now();
    (server, client)
}

async fn pump(mut out: OutboundPackets, sink: InterfaceSink, mut model: LossModel) {
    while let Some(packet) = out.recv().await {
        if model.should_drop() {
            continue;
        }
        let delay = Duration::from_millis(model.delay_ms());
        if delay.is_zero() {
            if !sink.deliver(packet) {
                break;
            }
        } else {
            let sink = sink.clone();
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                sink.deliver(packet);
            });
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_catch_up_runs_on_every_carrier_with_derived_bounds() {
    let (server, client) = iroh_pair().await;
    let (iroh, bounds) = catch_up_iroh(&server, &client).await;
    assert_eq!(iroh.reliable, Some(true));
    assert_eq!(iroh.rate, None);
    assert_eq!(bounds, StreamSyncLimits::default());

    let (server, client) = reticulum_tcp_pair(47_871).await;
    let (tcp, bounds) = catch_up(&server, &client).await;
    assert_eq!(
        (tcp.reliable, tcp.rate),
        (None, None),
        "best-effort over TCP cannot see past its first hop"
    );
    assert_eq!(bounds, StreamSyncLimits::default());

    let lossy = |seed| LossModel::new(seed).drop_per_mille(200).max_delay_ms(40);
    let (server, client) = reticulum_packet_pair(true, lossy).await;
    let (radio, bounds) = catch_up(&server, &client).await;
    assert_eq!(radio.reliable, Some(true));
    assert_eq!(radio.rate, Some(RateClass::Narrowband));
    assert_eq!(
        bounds,
        StreamSyncLimits::for_carrier(&radio).unwrap(),
        "the lane ran with the bounds the facts give"
    );
    assert!(bounds.max_frame_bytes() < StreamSyncLimits::default().max_frame_bytes());
    assert!(bounds.deadline() > StreamSyncLimits::default().deadline());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_that_may_drop_is_refused_at_both_ends() {
    let (server, client) = reticulum_packet_pair(false, LossModel::new).await;
    let (left, right) = halves().await;
    let alpn = Alpn::new(PROTOCOL);
    let (dialer_key, server_key) = (key(81), key(82));
    let (server_lane, dial_lane) = (lane(), lane());

    assert!(client.carrier_context().may_drop());
    let dialed = dial_lane
        .dial_noise(
            &client,
            server.local_peer_id(),
            &dialer_key,
            id_of(&server_key),
            left.session(),
        )
        .await;

    let serving = async {
        let accepted = server.accept(alpn.clone()).await.expect("accept");
        assert!(accepted.ingress.may_drop());
        server_lane
            .serve_noise_accepted(&server_key, accepted, |_| true, right.session())
            .await
    };
    let opening = client.connect_session(server.local_peer_id(), alpn.clone());
    let (served, opened) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(serving, opening)
    })
    .await
    .expect("refusal timed out");
    let outbound = opened.expect("raw link");
    assert!(
        outbound.context.may_drop(),
        "the outbound context says it too"
    );

    for (side, result) in [("server", served), ("dialer", dialed)] {
        assert!(
            matches!(
                result,
                Err(SyncLaneError::Sync(StreamSyncError::Unreliable))
            ),
            "{side} refuses a stream that may drop, got {result:?}"
        );
    }
    assert_eq!((left.count().await, right.count().await), (3, 2));
}

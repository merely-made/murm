use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use webrtc_carrier::native::str0m::RtcConfig;
use webrtc_carrier::native::{
    Answerer, AnswererConfig, Carrier, CarrierConfig, CarrierStats, DEDICATED_DRIVER_STACK_BYTES,
    DEDICATED_SCTP_WINDOW_BYTES, DEFAULT_SCTP_WINDOW_BYTES, DriverPlacement,
    LoopbackOfferer as Offerer, NativeError, loopback_pair, serve,
};
use webrtc_carrier::{
    Backpressure, FingerprintRole, FrameError, MAX_FRAME_BYTES, MAX_FRAME_PAYLOAD_BYTES,
    MAX_QUEUED_BYTES,
};

const HANDSHAKE_BUDGET: Duration = Duration::from_secs(20);

const DEDICATED: DriverPlacement = DriverPlacement::DedicatedThread {
    stack_bytes: DEDICATED_DRIVER_STACK_BYTES,
};

fn carrier_config_on(backpressure: Backpressure, placement: DriverPlacement) -> CarrierConfig {
    CarrierConfig {
        backpressure,
        open_timeout: HANDSHAKE_BUDGET,
        idle_timeout: Duration::from_secs(3),
        placement,
        ..CarrierConfig::default()
    }
}

fn carrier_config(backpressure: Backpressure) -> CarrierConfig {
    carrier_config_on(backpressure, DriverPlacement::SharedRuntime)
}

async fn connect(config: CarrierConfig) -> (Carrier, Carrier) {
    loopback_pair(config).await
}

async fn expect_frame(carrier: &mut Carrier, expected: &[u8]) {
    let frame = tokio::time::timeout(Duration::from_secs(10), carrier.recv_frame())
        .await
        .expect("a frame arrives within the budget")
        .expect("the session is still live")
        .expect("the stream has not ended");
    assert_eq!(frame, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn bounded_ping_frames_cross_in_both_directions_and_close_cleanly() {
    bounded_ping_frames(DriverPlacement::SharedRuntime).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bounded_ping_frames_cross_in_both_directions_on_a_dedicated_thread() {
    bounded_ping_frames(DEDICATED).await;
}

async fn bounded_ping_frames(placement: DriverPlacement) {
    let (mut answerer, offerer) =
        connect(carrier_config_on(Backpressure::default(), placement)).await;

    for round in 0u8..8 {
        let to_host = format!("ping {round}");
        offerer
            .send_frame(to_host.as_bytes())
            .await
            .expect("the browser side writes");
        expect_frame(&mut answerer, to_host.as_bytes()).await;

        let to_peer = format!("pong {round}");
        answerer
            .send_frame(to_peer.as_bytes())
            .await
            .expect("the host side writes");
    }

    let (mut peer_reader, _peer_writer, peer_control) = offerer.into_parts();
    for round in 0u8..8 {
        let expected = format!("pong {round}");
        let frame = tokio::time::timeout(Duration::from_secs(10), peer_reader.recv_frame())
            .await
            .expect("a frame arrives within the budget")
            .expect("the session is still live")
            .expect("the stream has not ended");
        assert_eq!(frame, expected.as_bytes());
    }

    let ceiling = vec![0x5au8; MAX_FRAME_PAYLOAD_BYTES];
    answerer
        .send_frame(&ceiling)
        .await
        .expect("a maximum-size frame is writable");
    let arrived = tokio::time::timeout(Duration::from_secs(15), peer_reader.recv_frame())
        .await
        .expect("the maximum-size frame arrives")
        .expect("the session is still live")
        .expect("the stream has not ended");
    assert_eq!(arrived.len(), MAX_FRAME_PAYLOAD_BYTES);
    assert_eq!(arrived, ceiling);

    let host_stats = answerer.stats();
    assert_eq!(host_stats.frames_received, 8, "eight pings, decoded");
    assert_eq!(
        host_stats.frames_sent, 9,
        "eight pongs and the ceiling frame"
    );
    assert_eq!(host_stats.malformed_datagrams, 0);
    assert!(
        host_stats.datagrams_received > 0 && host_stats.datagrams_sent > 0,
        "the loopback pair actually carried UDP: {host_stats:?}"
    );

    answerer.close().await.expect("a clean close");

    let ended = tokio::time::timeout(Duration::from_secs(10), peer_reader.recv_frame())
        .await
        .expect("the peer notices the close within the budget")
        .expect("a close is not a failure");
    assert!(ended.is_none(), "a closed session ends the stream");

    peer_control.join().await.expect("the peer ends cleanly");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversize_frame_is_rejected_from_its_prefix_on_the_wire() {
    an_oversize_frame_is_rejected(DriverPlacement::SharedRuntime).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversize_frame_is_rejected_from_its_prefix_on_a_dedicated_thread() {
    an_oversize_frame_is_rejected(DEDICATED).await;
}

async fn an_oversize_frame_is_rejected(placement: DriverPlacement) {
    let (mut answerer, offerer) =
        connect(carrier_config_on(Backpressure::default(), placement)).await;

    offerer
        .send_frame(b"well formed")
        .await
        .expect("the control frame is writable");
    expect_frame(&mut answerer, b"well formed").await;

    let (_peer_reader, peer_writer, _peer_control) = offerer.into_parts();
    peer_writer
        .send_message(u32::MAX.to_be_bytes().to_vec())
        .await
        .expect("the malformed message is put on the wire");

    let outcome = tokio::time::timeout(Duration::from_secs(10), answerer.recv_frame())
        .await
        .expect("the host reacts within the budget");

    match outcome {
        Err(NativeError::Frame(FrameError::Oversize { declared, max })) => {
            assert_eq!(declared, u64::from(u32::MAX));
            assert_eq!(max, MAX_FRAME_PAYLOAD_BYTES);
        },
        other => panic!("expected an oversize rejection, got {other:?}"),
    }

    let stats = answerer.stats();
    assert_eq!(
        stats.frames_received, 1,
        "only the control frame was ever decoded"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sustained_transfer_crosses_the_high_and_low_water_marks() {
    a_sustained_transfer_crosses_the_marks(DriverPlacement::SharedRuntime).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sustained_transfer_crosses_the_water_marks_on_a_dedicated_thread() {
    a_sustained_transfer_crosses_the_marks(DEDICATED).await;
}

async fn a_sustained_transfer_crosses_the_marks(placement: DriverPlacement) {
    let backpressure = Backpressure::new(8 * 1024, 2 * 1024).expect("separated marks");
    assert!(backpressure.high_water_bytes() < MAX_QUEUED_BYTES);

    let (answerer, offerer) = connect(carrier_config_on(backpressure, placement)).await;

    const FRAMES: usize = 400;
    const PAYLOAD: usize = 1024;
    let payload = vec![0xa5u8; PAYLOAD];
    let frame_len = PAYLOAD + 4;

    let (_peer_reader, peer_writer, peer_control) = offerer.into_parts();
    let sender = tokio::spawn(async move {
        for _ in 0..FRAMES {
            peer_writer
                .send_frame(&payload)
                .await
                .expect("the deferring write eventually succeeds");
        }
        peer_writer
    });

    let (mut host_reader, _host_writer, host_control) = answerer.into_parts();
    let mut received = 0usize;
    while received < FRAMES {
        let report = |what: &str, received: usize| -> String {
            format!(
                "{what} after {received}/{FRAMES} frames
  sender task finished: {}
  sender: {:?}
  host:   {:?}",
                sender.is_finished(),
                peer_control.stats(),
                host_control.stats(),
            )
        };
        match tokio::time::timeout(Duration::from_secs(10), host_reader.recv_frame()).await {
            Ok(Ok(Some(frame))) => {
                assert_eq!(frame.len(), PAYLOAD);
                received += 1;
            },
            Ok(Ok(None)) => panic!("{}", report("the stream ended", received)),
            Ok(Err(err)) => panic!(
                "{}",
                report(&format!("the session failed ({err})"), received)
            ),
            Err(_) => panic!("{}", report("the transfer stalled", received)),
        }
    }

    let peer_writer = sender.await.expect("the sender task finishes");
    drop(peer_writer);

    let sent = peer_control.stats();
    assert_eq!(sent.frames_sent as usize, FRAMES);

    assert!(
        sent.pauses > 0,
        "the high-water mark was never crossed in {FRAMES} frames: {sent:?}"
    );
    assert!(
        sent.resumes > 0,
        "the low-water mark never released the sender: {sent:?}"
    );
    assert!(
        sent.write_waits > 0,
        "the writer never had to wait, so nothing deferred: {sent:?}"
    );
    assert!(
        sent.peak_queued >= backpressure.high_water_bytes(),
        "peak queue {} never reached the high mark {}",
        sent.peak_queued,
        backpressure.high_water_bytes()
    );
    assert!(
        sent.peak_queued <= backpressure.high_water_bytes() + 4 * frame_len,
        "peak queue {} overshot the high mark {} by more than four frames",
        sent.peak_queued,
        backpressure.high_water_bytes()
    );

    let got = host_control.stats();
    assert_eq!(got.frames_received as usize, FRAMES);
    assert_eq!(got.bytes_received as usize, FRAMES * frame_len);
    assert!(got.peak_queued <= MAX_FRAME_BYTES, "the reader never sent");

    host_control.close().await.expect("a clean close");
    let _ = peer_control.join().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_terminates_promptly_and_nothing_spins() {
    cancellation_terminates_promptly(DriverPlacement::SharedRuntime).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_terminates_promptly_on_a_dedicated_thread() {
    cancellation_terminates_promptly(DEDICATED).await;
}

async fn cancellation_terminates_promptly(placement: DriverPlacement) {
    let (answerer, offerer) = connect(carrier_config_on(Backpressure::default(), placement)).await;

    offerer.send_frame(b"hello").await.expect("a live channel");
    let (mut host_reader, _host_writer, host_control) = answerer.into_parts();
    let frame = tokio::time::timeout(Duration::from_secs(10), host_reader.recv_frame())
        .await
        .expect("the frame arrives")
        .expect("the session is live")
        .expect("the stream has not ended");
    assert_eq!(frame, b"hello");

    let before = host_control.stats().iterations;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let idle_turns = host_control.stats().iterations - before;
    assert!(
        idle_turns < 250,
        "an idle session turned {idle_turns} times in 500ms, which is a hot loop"
    );

    let (_peer_reader, _peer_writer, peer_control) = offerer.into_parts();
    assert!(
        !peer_control.is_finished(),
        "a live driver reports itself finished under {placement:?}"
    );
    let cancelled_at = Instant::now();
    peer_control.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(5), peer_control.join())
        .await
        .expect("the cancelled driver finishes within the budget");
    assert!(
        matches!(outcome, Err(NativeError::Cancelled)),
        "expected Cancelled, got {outcome:?}"
    );
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(2),
        "cancellation took {:?}",
        cancelled_at.elapsed()
    );

    let before = host_control.stats().iterations;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let orphan_turns = host_control.stats().iterations - before;
    assert!(
        orphan_turns < 250,
        "a session whose peer vanished turned {orphan_turns} times in 500ms: {:?}",
        host_control.stats()
    );

    drop(host_reader);
    let ended = tokio::time::timeout(Duration::from_secs(10), host_control.close())
        .await
        .expect("the orphaned session shuts down within the budget");
    assert!(
        matches!(ended, Ok(()) | Err(NativeError::Closed)),
        "an orphaned session should end, got {ended:?}"
    );
}

const SURVIVOR_STACK_BYTES: usize = 1024 * 1024;

const CALM_TURNS_PER_SECOND: u64 = 600;

const CALM_TURNS_PER_SECOND_UNSHARED: u64 = 900;

struct SurvivorReport {
    frames_sent: usize,
    ended: Result<Result<(), NativeError>, tokio::time::error::Elapsed>,
    joined: Result<Result<(), NativeError>, tokio::time::error::Elapsed>,
    peak_turns_per_second: u64,
    stats: webrtc_carrier::native::CarrierStats,
}

async fn survive(
    config: CarrierConfig,
    offer_rx: std::sync::mpsc::Receiver<String>,
    answer_tx: std::sync::mpsc::Sender<String>,
    vanished: Arc<AtomicU64>,
) -> SurvivorReport {
    const PAYLOAD_BYTES: usize = 8 * 1024;
    const PUMP_CEILING: usize = 20_000;
    const SURVIVOR_BUDGET: Duration = Duration::from_secs(40);

    let mut answerer = Answerer::bind(AnswererConfig {
        bind: "127.0.0.1:0".parse().expect("a literal address"),
        advertise: Vec::new(),
        carrier: config,
    })
    .await
    .expect("the surviving answerer binds");

    let offer = offer_rx.recv().expect("the peer's offer arrives");
    let answer = answerer.answer(&offer).expect("an SDP answer");
    answer_tx.send(answer).expect("the peer takes the answer");

    let carrier = answerer
        .accept()
        .await
        .expect("the surviving end's channel opens");
    let (reader, writer, control) = carrier.into_parts();

    let peak = Arc::new(AtomicU64::new(0));
    let sampler = tokio::spawn({
        let probe = writer.clone();
        let peak = Arc::clone(&peak);
        let vanished = Arc::clone(&vanished);
        async move {
            let window = Duration::from_millis(200);
            let mut last = probe.stats().iterations;
            loop {
                tokio::time::sleep(window).await;
                let now = probe.stats().iterations;
                let turns = now.saturating_sub(last);
                last = now;
                if vanished.load(Ordering::Relaxed) == 1 {
                    peak.fetch_max(turns * 5, Ordering::Relaxed);
                }
            }
        }
    });

    let payload = vec![0xc3u8; PAYLOAD_BYTES];
    let mut frames_sent = 0usize;
    let ended = tokio::time::timeout(SURVIVOR_BUDGET, async {
        loop {
            match writer.send_frame(&payload).await {
                Ok(()) => {
                    frames_sent += 1;
                    if frames_sent >= PUMP_CEILING {
                        break Ok(());
                    }
                },
                Err(err) => break Err(err),
            }
        }
    })
    .await;

    sampler.abort();
    let stats = control.stats();
    drop(writer);
    drop(reader);
    let joined = tokio::time::timeout(Duration::from_secs(15), control.join()).await;

    SurvivorReport {
        frames_sent,
        ended,
        joined,
        peak_turns_per_second: peak.load(Ordering::Relaxed),
        stats,
    }
}

async fn vanish(
    config: CarrierConfig,
    offer_tx: std::sync::mpsc::Sender<String>,
    answer_rx: std::sync::mpsc::Receiver<String>,
    vanished: Arc<AtomicU64>,
) {
    const PREFIX_FRAMES: usize = 8;
    const FILL: Duration = Duration::from_millis(1_500);

    let mut offerer = Offerer::create(&config.channel_label).await;
    offer_tx
        .send(offerer.offer.clone())
        .expect("the survivor takes the offer");
    let answer = tokio::task::spawn_blocking(move || answer_rx.recv())
        .await
        .expect("the blocking wait finishes")
        .expect("an answer arrives");
    offerer.accept_answer(&answer);

    let peer_config = CarrierConfig {
        local_dtls_role: FingerprintRole::Client,
        ..config
    };
    let peer = serve(offerer.rtc, offerer.socket, peer_config)
        .await
        .expect("the vanishing peer's channel opens");
    let (mut peer_reader, peer_writer, peer_control) = peer.into_parts();

    for _ in 0..PREFIX_FRAMES {
        let frame = tokio::time::timeout(Duration::from_secs(20), peer_reader.recv_frame())
            .await
            .expect("the transfer starts within the budget")
            .expect("the session is live")
            .expect("the stream has not ended");
        assert!(!frame.is_empty());
    }

    tokio::time::sleep(FILL).await;

    vanished.store(1, Ordering::Relaxed);
    peer_control.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(10), peer_control.join()).await;
    drop(peer_writer);
    drop(peer_reader);
}

#[test]
fn a_vanished_peer_mid_transfer_ends_the_session_without_crashing() {
    let config = carrier_config(Backpressure::default());
    let window = config.sctp_window_bytes;
    assert_eq!(window, DEFAULT_SCTP_WINDOW_BYTES);
    let report = run_vanished_peer(config, SURVIVOR_STACK_BYTES);
    assert_vanished_peer(&report, window, Binds::ThisCrate, CALM_TURNS_PER_SECOND);
}

#[test]
fn a_vanished_peer_at_the_full_window_survives_on_a_dedicated_thread() {
    let config = CarrierConfig {
        open_timeout: HANDSHAKE_BUDGET,
        idle_timeout: Duration::from_secs(3),
        ..CarrierConfig::dedicated(DEDICATED_DRIVER_STACK_BYTES, DEDICATED_SCTP_WINDOW_BYTES)
    };
    let window = config.sctp_window_bytes;
    assert_eq!(window, DEDICATED_SCTP_WINDOW_BYTES);
    let report = run_vanished_peer(config, SURVIVOR_STACK_BYTES);
    assert_vanished_peer(
        &report,
        window,
        Binds::Str0m,
        CALM_TURNS_PER_SECOND_UNSHARED,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binds {
    ThisCrate,
    Str0m,
}

fn run_vanished_peer(config: CarrierConfig, survivor_stack_bytes: usize) -> SurvivorReport {
    let (offer_tx, offer_rx) = std::sync::mpsc::channel::<String>();
    let (answer_tx, answer_rx) = std::sync::mpsc::channel::<String>();
    let vanished = Arc::new(AtomicU64::new(0));

    let survivor = std::thread::Builder::new()
        .name("vanished-peer-survivor".to_owned())
        .stack_size(survivor_stack_bytes)
        .spawn({
            let config = config.clone();
            let vanished = Arc::clone(&vanished);
            move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a current-thread runtime on the small stack")
                    .block_on(survive(config, offer_rx, answer_tx, vanished))
            }
        })
        .expect("the small-stack survivor thread starts");

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime for the vanishing peer")
        .block_on(vanish(config, offer_tx, answer_rx, vanished));

    survivor.join().expect("the survivor thread did not die")
}

fn assert_vanished_peer(
    report: &SurvivorReport,
    window: usize,
    binds: Binds,
    calm_turns_per_second: u64,
) {
    println!(
        "survivor: {} frames written, window {window}, ended={:?}, joined={:?}, peak {} turns/s after the vanish\n  {:?}",
        report.frames_sent, report.ended, report.joined, report.peak_turns_per_second, report.stats
    );

    assert!(
        report.frames_sent > 0,
        "the survivor never wrote anything, so nothing was in flight to interrupt"
    );
    match binds {
        Binds::ThisCrate => assert!(
            report.stats.window_holds > 0,
            "the SCTP window ceiling never engaged, so this run did not exercise the fix: {:?}",
            report.stats
        ),
        Binds::Str0m => assert!(
            report.stats.sctp_buffered >= window / 2,
            "SCTP only reached {} bytes of a {window}-byte window, so this run never drove              the recursion the dedicated stack exists for: {:?}",
            report.stats.sctp_buffered,
            report.stats
        ),
    }
    assert!(
        report.stats.sctp_buffered <= window + MAX_FRAME_BYTES,
        "SCTP held {} bytes, past the {window}-byte window plus one frame",
        report.stats.sctp_buffered
    );

    let ended = report
        .ended
        .as_ref()
        .expect("the surviving writer stopped waiting");
    assert!(
        matches!(
            ended,
            Err(NativeError::Closed | NativeError::Socket(_) | NativeError::Write(_))
        ),
        "expected a matchable end for a vanished peer, got {ended:?}"
    );
    let joined = report
        .joined
        .as_ref()
        .expect("the driver finished within the budget");
    assert!(
        matches!(
            joined,
            Ok(()) | Err(NativeError::Closed | NativeError::Socket(_))
        ),
        "expected the driver to wind down, got {joined:?}"
    );
    assert!(
        report.peak_turns_per_second < calm_turns_per_second,
        "a session whose peer vanished turned {} times a second, past {calm_turns_per_second}: {:?}",
        report.peak_turns_per_second,
        report.stats
    );
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    windows,
    ignore = "binds every interface: runs on the Linux host (long-runs D1)"
)]
async fn a_wildcard_bind_connects_on_the_address_its_candidates_advertise() {
    a_wildcard_bind_connects(DriverPlacement::SharedRuntime).await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    windows,
    ignore = "binds every interface: runs on the Linux host (long-runs D1)"
)]
async fn a_wildcard_bind_connects_on_its_advertised_address_on_a_dedicated_thread() {
    a_wildcard_bind_connects(DEDICATED).await;
}

async fn a_wildcard_bind_connects(placement: DriverPlacement) {
    let config = carrier_config_on(Backpressure::default(), placement);
    let mut offerer = Offerer::create(&config.channel_label).await;

    let mut answerer = Answerer::bind(AnswererConfig {
        bind: "0.0.0.0:0".parse().expect("a literal address"),
        advertise: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        carrier: config.clone(),
    })
    .await
    .expect("the answerer binds to the wildcard address");

    assert!(
        answerer.local_addr().ip().is_unspecified(),
        "this test is only meaningful on a wildcard bind, got {}",
        answerer.local_addr()
    );
    assert_eq!(
        answerer.candidate_addr(),
        SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            answerer.local_addr().port()
        ),
        "the declared candidate is the advertised address on the bound port"
    );

    let answer = answerer.answer(&offerer.offer).expect("an SDP answer");
    assert!(
        answer.contains("127.0.0.1"),
        "the answer must carry the advertised candidate, not the wildcard"
    );
    offerer.accept_answer(&answer);

    let peer_config = CarrierConfig {
        local_dtls_role: FingerprintRole::Client,
        ..config.clone()
    };
    let (answered, offered) = tokio::join!(
        answerer.accept(),
        serve(offerer.rtc, offerer.socket, peer_config)
    );
    let mut answered = answered.expect("the wildcard-bound answerer's channel opens");
    let mut offered = offered.expect("the peer's channel opens");

    offered
        .send_frame(b"through the wildcard")
        .await
        .expect("the peer writes");
    expect_frame(&mut answered, b"through the wildcard").await;
    answered
        .send_frame(b"and back again")
        .await
        .expect("the wildcard-bound host writes");
    expect_frame(&mut offered, b"and back again").await;

    let stats = answered.stats();
    assert_eq!(stats.malformed_datagrams, 0);
    assert!(
        stats.datagrams_received > 0,
        "the wildcard socket never fed the engine: {stats:?}"
    );

    answered.close().await.expect("a clean close");
    let _ = offered.close().await;

    let stray = UdpSocket::bind("0.0.0.0:0")
        .await
        .expect("a wildcard UDP port");
    let rtc = RtcConfig::new().clear_codecs().build(Instant::now());
    let refused = serve(rtc, stray, carrier_config(Backpressure::default())).await;
    assert!(
        matches!(refused, Err(NativeError::NoCandidate(_))),
        "expected a NoCandidate refusal for a wildcard bind, got {refused:?}"
    );
}

const ECHO_FRAMES: usize = 200;
const ECHO_PAYLOAD_BYTES: usize = 16 * 1024;

struct EchoRun {
    elapsed: Duration,
    source: CarrierStats,
}

async fn echo_round_trip(config: CarrierConfig) -> EchoRun {
    let (answerer, offerer) = connect(config).await;

    let (mut echo_reader, echo_writer, echo_control) = answerer.into_parts();
    let (relay_tx, mut relay_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let echo_in = tokio::spawn(async move {
        for round in 0..ECHO_FRAMES {
            match echo_reader.recv_frame().await {
                Ok(Some(frame)) => relay_tx.send(frame).expect("the relay stays open"),
                other => panic!("the echoing end failed reading frame {round}: {other:?}"),
            }
        }
    });
    let echo_out = tokio::spawn(async move {
        while let Some(frame) = relay_rx.recv().await {
            echo_writer
                .send_frame(&frame)
                .await
                .expect("the echoing end writes back");
        }
        echo_control
    });

    let (mut reader, writer, control) = offerer.into_parts();
    let payload = vec![0x7eu8; ECHO_PAYLOAD_BYTES];
    let started = Instant::now();
    let sender = tokio::spawn({
        let writer = writer.clone();
        let payload = payload.clone();
        async move {
            for _ in 0..ECHO_FRAMES {
                writer
                    .send_frame(&payload)
                    .await
                    .expect("the source writes");
            }
        }
    });

    for round in 0..ECHO_FRAMES {
        let frame = match reader.recv_frame().await {
            Ok(Some(frame)) => frame,
            other => panic!(
                "source read {round}: {other:?}
  source: {:?}",
                control.stats()
            ),
        };
        assert_eq!(frame.len(), ECHO_PAYLOAD_BYTES);
    }
    let elapsed = started.elapsed();
    let source = control.stats();

    sender.await.expect("the sending task finishes");
    echo_in.await.expect("the echoing end's reader finishes");
    let echo_control = echo_out.await.expect("the echoing end's writer finishes");
    drop(writer);
    drop(reader);
    let _ = control.close().await;
    let _ = echo_control.close().await;

    EchoRun { elapsed, source }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raised_window_on_a_dedicated_thread_stops_holding_every_frame() {
    let idle_timeout = Duration::from_secs(30);

    let baseline = echo_round_trip(CarrierConfig {
        idle_timeout,
        ..carrier_config(Backpressure::default())
    })
    .await;

    const STR0M_CEILING_BYTES: usize = 128 * 1024;
    let raised = echo_round_trip(CarrierConfig {
        open_timeout: HANDSHAKE_BUDGET,
        idle_timeout,
        ..CarrierConfig::dedicated(DEDICATED_DRIVER_STACK_BYTES, STR0M_CEILING_BYTES)
    })
    .await;

    let bytes = (ECHO_FRAMES * ECHO_PAYLOAD_BYTES) as f64;
    let rate = |elapsed: Duration| bytes / elapsed.as_secs_f64() / (1024.0 * 1024.0);
    println!(
        "echo {ECHO_FRAMES} x {ECHO_PAYLOAD_BYTES} B, one round trip each:\n  \
         shared runtime,   window {DEFAULT_SCTP_WINDOW_BYTES:>6} B: {:>10.3?} ({:.2} MiB/s), \
         {} window holds\n  \
         dedicated thread, window {STR0M_CEILING_BYTES:>6} B: {:>10.3?} ({:.2} MiB/s), \
         {} window holds",
        baseline.elapsed,
        rate(baseline.elapsed),
        baseline.source.window_holds,
        raised.elapsed,
        rate(raised.elapsed),
        raised.source.window_holds,
    );

    assert_eq!(baseline.source.frames_sent as usize, ECHO_FRAMES);
    assert_eq!(raised.source.frames_sent as usize, ECHO_FRAMES);

    assert!(
        baseline.source.window_holds >= ECHO_FRAMES as u64 / 2,
        "a {DEFAULT_SCTP_WINDOW_BYTES}-byte window against {ECHO_PAYLOAD_BYTES}-byte frames \
         held only {} times in {ECHO_FRAMES} frames, so this run did not reproduce stop-and-wait",
        baseline.source.window_holds
    );
    assert!(
        raised.source.window_holds < ECHO_FRAMES as u64 / 8,
        "the raised window still held {} times in {ECHO_FRAMES} frames, against {} at the default",
        raised.source.window_holds,
        baseline.source.window_holds
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_frame_pump_hides_frame_boundaries_from_a_line_reader() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use webrtc_carrier::native::stream_over_frames;

    let (answerer, offerer) = connect(CarrierConfig::default()).await;
    let (a_read, a_write, _a_control) = answerer.into_parts();
    let (b_read, b_write, _b_control) = offerer.into_parts();
    let (mut host, _host_pump) = stream_over_frames(a_read, a_write);
    let (peer, _peer_pump) = stream_over_frames(b_read, b_write);

    let long = "x".repeat(MAX_FRAME_PAYLOAD_BYTES * 3 + 17);
    let written = format!("{long}\n{{\"id\":1}}\n{{\"id\":2}}\n");
    host.write_all(written.as_bytes())
        .await
        .expect("the host writes its lines");
    host.flush().await.expect("the host flushes");

    let mut lines = BufReader::new(peer).lines();
    let first = lines
        .next_line()
        .await
        .expect("the peer reads")
        .expect("a first line");
    assert_eq!(
        first.len(),
        long.len(),
        "a line spanning several frames must arrive as one line"
    );
    assert_eq!(first, long, "and byte-for-byte the same line");

    assert_eq!(
        lines.next_line().await.expect("the peer reads").as_deref(),
        Some("{\"id\":1}"),
        "two short lines sharing a frame stay two lines"
    );
    assert_eq!(
        lines.next_line().await.expect("the peer reads").as_deref(),
        Some("{\"id\":2}"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_stream_ends_its_pump() {
    use webrtc_carrier::native::stream_over_frames;

    let (answerer, offerer) = connect(CarrierConfig::default()).await;
    let (a_read, a_write, _a_control) = answerer.into_parts();
    let (b_read, b_write, _b_control) = offerer.into_parts();
    let (host, host_pump) = stream_over_frames(a_read, a_write);
    let (_peer, _peer_pump) = stream_over_frames(b_read, b_write);

    drop(host);

    let end = tokio::time::timeout(Duration::from_secs(5), host_pump)
        .await
        .expect("the pump ends promptly rather than spinning")
        .expect("the pump task does not panic");
    assert!(
        end.is_clean(),
        "dropping the stream is an ordinary end, got {end}"
    );
}

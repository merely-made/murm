// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A killed peer off the overlay, a child process of this test binary.

use transport::Alpn;

use super::*;

const KILLED_PEER_SEED: &str = "MURM_SYNC_KILLED_PEER_SEED";
const KILLED_PEER_ALPN: &str = "mere/test/killed/v1";

/// The killed peer of the tests below: binds a carrier, prints its ticket,
/// and waits to be killed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a child process of the killed-peer tests"]
async fn killed_peer_child() {
    let Ok(seed) = std::env::var(KILLED_PEER_SEED) else {
        return;
    };
    let seed: u8 = seed.parse().expect("seed");
    let (builder, _) = carrier_builder([seed; 32]);
    let child = builder
        .alpns(vec![Alpn::new(KILLED_PEER_ALPN)])
        .loopback()
        .bind()
        .await
        .expect("bind the child");
    // Keep the ticket on its own line in either harness mode.
    println!("\nCHILD_TICKET {}", child.ticket().await.expect("ticket"));
    use std::io::Write as _;
    std::io::stdout().flush().expect("flush");
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// Kills the child when dropped, so a failing test leaves nothing running.
struct ChildPeer(std::process::Child);

impl ChildPeer {
    async fn spawn(seed: u8) -> (Self, String) {
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "overlay::tests::killed::killed_peer_child",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(KILLED_PEER_SEED, seed.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the child");
        let stdout = child.stdout.take().expect("child stdout");
        let peer = ChildPeer(child);
        let reader = tokio::task::spawn_blocking(move || {
            use std::io::BufRead as _;
            std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .find_map(|line| line.strip_prefix("CHILD_TICKET ").map(str::to_string))
        });
        let ticket = within("child ticket", Duration::from_secs(60), reader)
            .await
            .expect("ticket reader")
            .expect("the child printed its ticket");
        (peer, ticket)
    }
}

impl Drop for ChildPeer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// When each rule let go of a killed child, measured from the kill.
#[derive(Debug)]
struct KilledPeer {
    /// The held connection's close event.
    closed: Duration,
    /// The live rule's first "not connected".
    not_connected: Duration,
    /// iroh's path rule, read once at 59 s. Not at 60 s: iroh drops the path
    /// 60 s after the peer's actor last stirred, which can be the kill itself.
    path_at_59_s: bool,
    /// iroh's path rule's first "not connected" from 59 s, if within 150 s.
    path_cleared: Option<Duration>,
}

/// A child off the overlay holding one own-ALPN connection, killed and read by
/// `rule` and by iroh's path, while `pollers` tasks read the directory and the
/// child's paths every 200 ms, as djinn's directory does.
async fn killed_peer_off_the_overlay(
    seed: u8,
    rule: LiveRule,
    pollers: usize,
) -> Result<KilledPeer, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let topic = [seed; 32];
    let parent = Arc::new(mounted([seed; 32], IrohOverlay::builder()).await);
    let (mut child, ticket) = ChildPeer::spawn(seed + 1).await;
    let child_id = parent
        .add_peer_ticket(&ticket)
        .await
        .map_err(|e| e.to_string())?;
    parent
        .set_topics(child_id, &[topic])
        .await
        .map_err(|e| e.to_string())?;
    let connect = parent
        .carrier()
        .connect_raw(child_id, KILLED_PEER_ALPN.as_bytes());
    let held = within("connect", Duration::from_secs(20), connect)
        .await
        .map_err(|e| e.to_string())?;
    let (mut send, _recv) = held.open_bi().await.map_err(|e| e.to_string())?;
    send.write_all(b"held").await.map_err(|e| e.to_string())?;
    let settling = std::time::Instant::now();
    loop {
        let live = reads_connected(&parent, child_id, topic, rule).await;
        let path = reads_connected(&parent, child_id, topic, LiveRule::Path).await;
        if live && path {
            break;
        }
        if settling.elapsed() > Duration::from_secs(10) {
            return Err(format!(
                "a live child off the overlay read not connected before the kill \
                 (rule {live}, path {path})"
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let polling: Vec<_> = (0..pollers)
        .map(|_| {
            let (parent, stop) = (Arc::clone(&parent), Arc::clone(&stop));
            tokio::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    let _ = parent.peers_for_topic(topic).await;
                    let _ = parent.carrier().peer_paths(child_id).await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            })
        })
        .collect();
    let killed = std::time::Instant::now();
    let close_event = tokio::spawn({
        let held = held.clone();
        async move {
            held.closed().await;
            killed.elapsed()
        }
    });
    child.0.kill().map_err(|e| e.to_string())?;
    let _ = child.0.wait();
    let not_connected = loop {
        if !reads_connected(&parent, child_id, topic, rule).await {
            break killed.elapsed();
        }
        if killed.elapsed() > Duration::from_secs(60) {
            return Err("the live rule still read the killed child connected at 60 s".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let closed = within("close event", Duration::from_secs(60), close_event)
        .await
        .map_err(|e| e.to_string())?;
    tokio::time::sleep(Duration::from_secs(59).saturating_sub(killed.elapsed())).await;
    let path_at_59_s = reads_connected(&parent, child_id, topic, LiveRule::Path).await;
    let mut path_cleared = None;
    while killed.elapsed() < Duration::from_secs(150) {
        if !reads_connected(&parent, child_id, topic, LiveRule::Path).await {
            path_cleared = Some(killed.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    stop.store(true, Ordering::SeqCst);
    for task in polling {
        let _ = task.await;
    }
    drop((send, held));
    close_quietly(&parent, "parent").await;
    Ok(KilledPeer {
        closed,
        not_connected,
        path_at_59_s,
        path_cleared,
    })
}

/// Off the overlay, a killed peer reads not connected when its last connection
/// closes, and three directory pollers do not move that delay; iroh's path
/// takes 60 s or more (rulings 47, 48, 53, 55).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_killed_peer_off_the_overlay_reads_not_connected_when_its_connection_closes() {
    let (quiet, polled) = tokio::join!(
        killed_peer_off_the_overlay(130, LiveRule::Live, 0),
        killed_peer_off_the_overlay(134, LiveRule::Live, 3)
    );
    let (quiet, polled) = (quiet.unwrap(), polled.unwrap());
    for (name, run) in [("quiet", &quiet), ("three pollers", &polled)] {
        println!(
            "killed peer, {name}: close event {:?}, live rule not connected {:?}, \
             path rule at 59 s {}, path rule cleared {:?}",
            run.closed, run.not_connected, run.path_at_59_s, run.path_cleared
        );
    }
    for (name, run) in [("quiet", &quiet), ("polled", &polled)] {
        assert!(
            run.not_connected + Duration::from_millis(250) >= run.closed
                && run.not_connected <= run.closed + Duration::from_secs(2),
            "{name}: not connected within 2 s of the close event: {run:?}"
        );
        assert!(
            run.path_at_59_s
                && run
                    .path_cleared
                    .is_none_or(|cleared| cleared >= Duration::from_secs(60)),
            "{name}: the control, iroh's path, reads the killed peer connected for 60 s or \
             more: {run:?}"
        );
    }
    // Each run against its own close event (ruling 53).
    let delay = |run: &KilledPeer| run.not_connected.saturating_sub(run.closed);
    let moved = delay(&quiet).abs_diff(delay(&polled));
    assert!(
        moved <= Duration::from_secs(2),
        "polling moved the live rule's delay after the close event by {moved:?}"
    );
}

/// The killed-peer scenario fails without the count: off the overlay, only
/// the carrier's open-connection count says a live peer is connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_count_the_killed_peer_scenario_fails() {
    let failed = killed_peer_off_the_overlay(138, LiveRule::NoCount, 0)
        .await
        .expect_err("without the count, the scenario must fail");
    assert!(failed.contains("before the kill"), "{failed}");
}

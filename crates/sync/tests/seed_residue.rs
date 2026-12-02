// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! What mounting the overlay leaves of the carrier's signing seed (vault lock
//! ruling 51), the overlay half. The carrier half is `mere-transport`'s
//! `tests/seed_residue.rs`, whose tracker this includes by path.
//!
//! The baseline is the carrier alone, bound, asked its questions, signing
//! once through its address signer, and closed. The measured shape mounts
//! the overlay on that carrier (address book and its lookup, discovery,
//! gossip), tags a topic, subscribes, drops the overlay, then closes the
//! carrier. Neither the overlay nor the host holds a key of its own
//! (decision 2), so a block, freed or live, whose size is in every overlay
//! run and in no baseline run fails. Each shape runs twenty times, each run
//! after its own positive control, and every hit prints the step it was
//! seen in and the step its block was allocated in. mDNS is not
//! mounted: it opens a socket on every interface, which the single-host
//! tests do not (long-runs D1).
//!
//! No libtest harness: the allocator is process-wide.

#[path = "../../transport/tests/residue/mod.rs"]
mod residue;

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use murm_sync::IrohOverlay;
use residue::*;
use transport::{IrohTransport, Transport};

const RUNS: usize = 20;

const STEPS: [&str; 10] = [
    "start",
    "bind",
    "ask",
    "mount",
    "add_peer",
    "set_topics",
    "subscribe",
    "publish",
    "drop overlay",
    "close",
];

fn step(phase: usize) -> &'static str {
    match phase {
        99 => "disarm",
        UNTRACKED => "before arming",
        p => STEPS.get(p).copied().unwrap_or("?"),
    }
}

/// One armed run: the sizes of blocks freed uncleared, and of blocks still
/// live at disarm, that held the seed.
struct Run {
    freed: Vec<usize>,
    live: Vec<usize>,
}

fn measure<F>(rt: &tokio::runtime::Runtime, name: &str, work: impl Fn() -> F) -> Vec<Run>
where
    F: Future<Output = ()> + Send + 'static,
{
    (0..RUNS)
        .map(|_| {
            positive_control(&canary_bytes(0));
            clear_canaries();
            plant(0, "carrier seed", &canary_bytes::<32>(0), true);
            let future = work();
            phase(0);
            arm();
            rt.block_on(async { tokio::spawn(future).await.unwrap() });
            // Let the runtime's workers finish what the close handed them.
            rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(300)).await });
            let (hits, overflow) = disarm();
            assert!(!overflow, "{name}: the allocation table overflowed");
            let sizes = |live: bool| {
                let mut sizes: Vec<usize> = hits
                    .iter()
                    .filter(|h| h.live == live)
                    .map(|h| h.size)
                    .collect();
                sizes.sort_unstable();
                sizes
            };
            for h in &hits {
                println!(
                    "  {name}: {} {}-byte block, seen in {}, allocated in {}",
                    if h.live { "live" } else { "freed" },
                    h.size,
                    step(h.phase),
                    step(h.born)
                );
            }
            let (freed, live) = (sizes(false), sizes(true));
            println!(
                "seed residue {name}: live {live:?}, freed uncleared {} {freed:?}",
                freed.len()
            );
            Run { freed, live }
        })
        .collect()
}

async fn bind(seed: &'static [u8; 32]) -> IrohTransport {
    IrohTransport::builder_from_seed_ref(seed)
        .loopback()
        .bind()
        .await
        .unwrap()
}

/// The questions both shapes ask the carrier, and one signature.
async fn ask(carrier: &IrohTransport) {
    let me = carrier.local_peer_id();
    carrier.endpoint_addr().await.unwrap();
    assert!(carrier.address_signer().sign(b"address record").is_some());
    carrier.peer_ticket(me).await.unwrap();
    carrier.peer_paths(me).await.unwrap();
}

/// The baseline: the carrier alone.
async fn carrier_alone(seed: &'static [u8; 32]) {
    phase(1);
    let carrier = bind(seed).await;
    phase(2);
    ask(&carrier).await;
    phase(9);
    carrier.close().await.unwrap();
    drop(carrier);
}

/// The overlay mounted on the carrier, used, and dropped before the close.
async fn overlay_mounted(seed: &'static [u8; 32]) {
    phase(1);
    let carrier = Arc::new(bind(seed).await);
    phase(2);
    ask(&carrier).await;
    phase(3);
    let overlay = IrohOverlay::builder()
        .discovery()
        .gossip()
        .mount(Arc::clone(&carrier))
        .await
        .unwrap();
    let topic = [0x51; 32];
    let me = overlay.local_peer_id();
    phase(4);
    overlay
        .add_peer(overlay.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    phase(5);
    overlay.set_topics(me, &[topic]).await.unwrap();
    phase(6);
    let handle = overlay.subscribe(topic).await.unwrap();
    phase(7);
    handle.publish(b"residue".to_vec()).await.unwrap();
    overlay.peers_for_topic(topic).await.unwrap();
    phase(8);
    drop(handle);
    drop(overlay);
    phase(9);
    carrier.close().await.unwrap();
    drop(carrier);
}

/// Blocks, `(live, size)`, in every measured run and in no baseline run.
fn overlays_own(runs: &[Run], baseline: &[Run]) -> BTreeSet<(bool, usize)> {
    let blocks = |run: &Run| -> BTreeSet<(bool, usize)> {
        let freed = run.freed.iter().map(|&size| (false, size));
        freed
            .chain(run.live.iter().map(|&size| (true, size)))
            .collect()
    };
    let seen: BTreeSet<(bool, usize)> = baseline.iter().flat_map(blocks).collect();
    let mut always = blocks(&runs[0]);
    for run in &runs[1..] {
        always = always.intersection(&blocks(run)).copied().collect();
    }
    always.difference(&seen).copied().collect()
}

fn main() {
    let seed: [u8; 32] = canary_bytes(0);
    positive_control(&seed);
    clear_canaries();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // Borrowed by every run; allocated before arming, so never scanned.
    let seed: &'static [u8; 32] = Box::leak(Box::new(seed));
    plant(0, "carrier seed", seed, true);

    let baseline = measure(&rt, "carrier alone", || carrier_alone(seed));
    let mounted = measure(&rt, "overlay mounted", || overlay_mounted(seed));
    clear_canaries();
    drop(rt);

    let own = overlays_own(&mounted, &baseline);
    println!("seed residue overlay: blocks (live, size) beyond the carrier alone {own:?}");
    if !own.is_empty() {
        println!("seed residue: FAILED overlay: the overlay's own blocks {own:?}");
        std::process::exit(1);
    }
    println!("seed residue: the overlay adds nothing beyond the carrier alone");
}

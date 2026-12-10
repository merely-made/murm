// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! What a carrier bind leaves of its signing seed (vault lock ruling 51), the
//! carrier half: castellan's residue tracker, included by path, in one
//! process. The overlay half is `murm-sync`'s `tests/seed_residue.rs`.
//!
//! Each run binds and closes once, armed, as a spawned task (so its frames
//! are heap allocations the tracker sees, as in a resident), and lists the
//! blocks that held the seed when freed uncleared. `IrohTransport` is
//! measured against iroh built the way it builds it (its config, a memory
//! lookup, a hook), nested as deep, so what it adds beyond iroh is its own:
//! a block, freed or still live, whose size is in every transport run and in
//! no baseline run fails. Between bind and close the transport is asked each
//! question that reads iroh's endpoint, and signs once through its address
//! signer (decision 2). Each shape runs five times, so one-off scheduling
//! blocks do not count. iroh alone is reported, never failed on.
//!
//! Every shape binds loopback, as single-host tests do (long-runs D1).
//!
//! No libtest harness: the allocator is process-wide.

#[path = "residue/mod.rs"]
mod residue;

use std::collections::BTreeSet;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};
use std::pin::Pin;

use residue::*;
use transport::iroh_transport::{DEFAULT_KEEP_ALIVE, DEFAULT_MAX_IDLE_TIMEOUT};
use transport::{BindIps, IrohTransport, Transport};

const RUNS: usize = 5;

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
            let future = work();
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
            let (freed, live) = (sizes(false), sizes(true));
            println!(
                "seed residue {name}: live {live:?}, freed uncleared {} {freed:?}",
                freed.len()
            );
            Run { freed, live }
        })
        .collect()
}

/// A connection hook that does nothing, standing in for the transport's.
#[derive(Clone, Debug)]
struct NoHook;

impl iroh::endpoint::EndpointHooks for NoHook {}

/// The IPv6 bind as `IrohTransport` asks for it: required only where this
/// host has IPv6 on loopback.
fn v6_bind() -> iroh::endpoint::BindOpts {
    iroh::endpoint::BindOpts::default().set_is_required(BindIps::LOOPBACK.v6_available())
}

/// iroh alone, at its defaults.
async fn iroh_alone(seed: &'static [u8; 32]) {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(seed))
        .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind_addr_with_opts(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0), v6_bind())
        .unwrap()
        .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
        .bind()
        .await
        .unwrap();
    endpoint.close().await;
}

/// iroh built as `IrohTransport` builds it, boxed where it is made.
#[allow(clippy::type_complexity)]
fn bind_iroh_like(
    seed: &[u8; 32],
) -> Pin<Box<impl Future<Output = Result<iroh::Endpoint, impl std::fmt::Debug>>>> {
    let config = iroh::endpoint::QuicTransportConfig::builder()
        .keep_alive_interval(DEFAULT_KEEP_ALIVE)
        .max_idle_timeout(Some(DEFAULT_MAX_IDLE_TIMEOUT.try_into().unwrap()))
        .build();
    Box::pin(
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Custom(iroh::RelayMap::empty()))
            .address_lookup(iroh::address_lookup::memory::MemoryLookup::new())
            .secret_key(iroh::SecretKey::from_bytes(seed))
            .transport_config(config)
            .hooks(NoHook)
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .bind_addr_with_opts(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0), v6_bind())
            .unwrap()
            .bind(),
    )
}

/// Two async layers, as `IrohTransport`'s `bind` and its inner bind.
async fn iroh_like_outer(seed: &'static [u8; 32]) -> iroh::Endpoint {
    iroh_like_inner(seed).await
}

async fn iroh_like_inner(seed: &'static [u8; 32]) -> iroh::Endpoint {
    bind_iroh_like(seed).await.unwrap()
}

/// The `IrohTransport` baseline: its endpoint, bound, closed and dropped.
async fn iroh_like(seed: &'static [u8; 32]) {
    let endpoint = iroh_like_outer(seed).await;
    endpoint.addr();
    endpoint.close().await;
    drop(endpoint);
}

/// `IrohTransport`, asked each question that reads its endpoint, and signing
/// once as an overlay's address records do.
async fn iroh_transport(seed: &'static [u8; 32]) {
    let bound = IrohTransport::builder_from_seed_ref(seed)
        .loopback()
        .bind()
        .await
        .unwrap();
    let me = bound.local_peer_id();
    bound.endpoint_addr().await.unwrap();
    assert!(bound.address_signer().sign(b"address record").is_some());
    bound.peer_ticket(me).await.unwrap();
    bound.peer_paths(me).await.unwrap();
    bound.close().await.unwrap();
    drop(bound);
}

/// Blocks, `(live, size)`, in every transport run and in no baseline run.
fn transports_own(runs: &[Run], baseline: &[Run]) -> BTreeSet<(bool, usize)> {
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
    plant(0, "transport seed", seed, true);

    let iroh = measure(&rt, "iroh endpoint alone", || iroh_alone(seed));
    let iroh_base = measure(&rt, "iroh built as IrohTransport builds it", || {
        iroh_like(seed)
    });
    let iroh_carrier = measure(&rt, "iroh transport", || iroh_transport(seed));
    clear_canaries();
    drop(rt);

    // iroh's own blocks are reported, never failed on: they are its.
    println!(
        "seed residue iroh as IrohTransport builds it: blocks beyond iroh alone {:?}",
        transports_own(&iroh_base, &iroh)
    );
    let own = transports_own(&iroh_carrier, &iroh_base);
    println!("seed residue iroh transport: blocks (live, size) beyond its baseline {own:?}");
    if !own.is_empty() {
        println!("seed residue: FAILED iroh transport: the transport's own blocks {own:?}");
        std::process::exit(1);
    }
    println!("seed residue: the carrier adds nothing beyond its baseline");
}

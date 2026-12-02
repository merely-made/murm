// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Replies on an accepted connection while the two carriers also hold a
//! connection the other way, with segmentation offload on and off
//! (murm_under_p2mere D23).
//!
//! iroh #4708: on Windows with offload on, such replies are silently lost.
//! The shape is that issue's repro, run through `IrohTransport`: each round
//! the dialer opens a fresh connection, sends 16 bytes and waits for a
//! 4,000-byte reply, while the listener asks over its own standing
//! connection to the dialer.
//!
//! `BOTH_WAYS_ROUNDS` and `BOTH_WAYS_REPLY_MS` override the round count and
//! the wait for one reply.

use std::time::Duration;

use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use transport::{IrohTransport, PeerID, Transport};

const ALPN: &[u8] = b"murm/both-ways/0";
const REPLY: usize = 4000;

/// Answers every request stream on a connection with `size` bytes.
#[derive(Debug, Clone)]
struct Reply {
    size: usize,
}

impl ProtocolHandler for Reply {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let size = self.size;
        while let Ok((mut send, mut recv)) = connection.accept_bi().await {
            tokio::spawn(async move {
                if recv.read_to_end(1024).await.is_ok() {
                    let _ = send.write_all(&vec![7u8; size]).await;
                    let _ = send.finish();
                    let _ = send.stopped().await;
                }
            });
        }
        Ok(())
    }
}

/// One request on `conn`; the reply's length.
async fn ask(conn: &Connection) -> Option<usize> {
    let (mut send, mut recv) = conn.open_bi().await.ok()?;
    send.write_all(&[1u8; 16]).await.ok()?;
    send.finish().ok()?;
    Some(recv.read_to_end(1 << 20).await.ok()?.len())
}

/// A loopback carrier with `offload` set, or the default when `None`.
async fn carrier(seed: u8, offload: Option<bool>, reply: usize) -> (IrohTransport, PeerID) {
    let mut builder = IrohTransport::builder_from_seed_ref(&[seed; 32]).loopback();
    if let Some(on) = offload {
        builder = builder.segmentation_offload(on);
    }
    let transport = builder.bind().await.expect("bind");
    transport.accept_protocol_exact(ALPN, Reply { size: reply });
    let id = transport.local_peer_id();
    (transport, id)
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Rounds whose reply did not arrive in time, of `rounds`.
async fn missing_replies(seeds: (u8, u8), offload: Option<bool>, both_ways: bool) -> (u64, u64) {
    let rounds = setting("BOTH_WAYS_ROUNDS", 100);
    let wait = Duration::from_millis(setting("BOTH_WAYS_REPLY_MS", 3000));
    let (listener, listener_id) = carrier(seeds.0, offload, REPLY).await;
    let (dialer, dialer_id) = carrier(seeds.1, offload, 64).await;
    listener
        .add_peer(dialer.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    dialer
        .add_peer(listener.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let reverse = match both_ways {
        true => Some(
            listener
                .connect_exact(dialer_id, ALPN)
                .await
                .expect("the listener dials back"),
        ),
        false => None,
    };
    let mut missing = 0;
    for _ in 0..rounds {
        let conn = dialer
            .connect_exact(listener_id, ALPN)
            .await
            .expect("the dialer connects");
        let side = reverse
            .clone()
            .map(|r| tokio::spawn(async move { ask(&r).await }));
        match tokio::time::timeout(wait, ask(&conn)).await {
            Ok(Some(n)) if n == REPLY => {},
            _ => missing += 1,
        }
        if let Some(side) = side {
            let _ = tokio::time::timeout(wait, side).await;
        }
        conn.close(0u32.into(), b"done");
    }
    let _ = listener.close().await;
    let _ = dialer.close().await;
    (missing, rounds)
}

/// The carrier's default setting loses no reply, in either shape.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_default_setting_loses_no_reply() {
    for (seeds, both_ways) in [((201, 202), false), ((203, 204), true)] {
        let (missing, rounds) = missing_replies(seeds, None, both_ways).await;
        assert_eq!(
            missing, 0,
            "{missing} of {rounds} replies missing (both ways: {both_ways})"
        );
    }
}

/// The issue's own setup on bare iroh, as the control for the carrier's
/// numbers: IPv4 loopback only, no relay, default QUIC settings but for
/// offload.
async fn bare(lookup: &MemoryLookup, offload: bool, reply: usize) -> Endpoint {
    let config = QuicTransportConfig::builder()
        .enable_segmentation_offload(offload)
        .build();
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .address_lookup(lookup.clone())
        .secret_key(SecretKey::generate())
        .bind_addr("127.0.0.1:0")
        .expect("bind address")
        .transport_config(config)
        .bind()
        .await
        .expect("bind");
    let addr = EndpointAddr::new(endpoint.id())
        .with_addrs(endpoint.bound_sockets().into_iter().map(TransportAddr::Ip));
    lookup.add_endpoint_info(addr);
    let router = Router::builder(endpoint.clone())
        .accept(ALPN, Reply { size: reply })
        .spawn();
    std::mem::forget(router);
    endpoint
}

/// [`missing_replies`] on bare iroh endpoints.
async fn bare_missing_replies(offload: bool, both_ways: bool) -> (u64, u64) {
    let rounds = setting("BOTH_WAYS_ROUNDS", 100);
    let wait = Duration::from_millis(setting("BOTH_WAYS_REPLY_MS", 3000));
    let lookup = MemoryLookup::new();
    let listener = bare(&lookup, offload, REPLY).await;
    let dialer = bare(&lookup, offload, 64).await;
    let reverse = match both_ways {
        true => Some(
            listener
                .connect(dialer.id(), ALPN)
                .await
                .expect("the listener dials back"),
        ),
        false => None,
    };
    let mut missing = 0;
    for _ in 0..rounds {
        let conn = dialer
            .connect(listener.id(), ALPN)
            .await
            .expect("the dialer connects");
        let side = reverse
            .clone()
            .map(|r| tokio::spawn(async move { ask(&r).await }));
        match tokio::time::timeout(wait, ask(&conn)).await {
            Ok(Some(n)) if n == REPLY => {},
            _ => missing += 1,
        }
        if let Some(side) = side {
            let _ = tokio::time::timeout(wait, side).await;
        }
        conn.close(0u32.into(), b"done");
    }
    listener.close().await;
    dialer.close().await;
    (missing, rounds)
}

/// The measurement behind the default: missing replies for each setting and
/// shape, on bare iroh (the control) and through the carrier. Prints;
/// asserts nothing, since the loss is the platform's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement: run with --ignored --nocapture"]
async fn missing_replies_by_setting() {
    let os = std::env::consts::OS;
    let mut seed = 210;
    for both_ways in [false, true] {
        for offload in [true, false] {
            let (missing, rounds) = bare_missing_replies(offload, both_ways).await;
            println!(
                "os={os} bare iroh offload={offload} both_ways={both_ways}: {missing} of {rounds} missing"
            );
            let (missing, rounds) =
                missing_replies((seed, seed + 1), Some(offload), both_ways).await;
            seed += 2;
            println!(
                "os={os} carrier offload={offload} both_ways={both_ways}: {missing} of {rounds} missing"
            );
        }
    }
}

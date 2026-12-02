// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! New-shape space probe: an `IrohOverlay` mounted on an `IrohTransport`,
//! and `JoinedSpace`.
//!
//! The same flags and JSON lines as the old-shape probe built before the
//! overlay flip (`shape` reads `new`), so the two converge against each
//! other. Two processes find each other through ticket files: the dialer adds
//! the other's address, the listener only tags its id. `--network` sets the
//! carrier's network id as 64 hex digits; a probe on another network must not
//! converge with one on the default.
//!
//! ```text
//! space_probe --seed 1 --space probe --write 3 --expect 6 \
//!     --ticket-out a.ticket --peer-ticket b.ticket [--dial] [--timeout 60] \
//!     [--network HEX]
//! ```

use std::sync::Arc;
use std::time::{Duration, Instant};

use muniment::MemoryBackend;
use murm_sync::{IrohOverlay, JoinedSpace, sync_overlay_topic};
use p2panda_core::{Body, Hash, Header, Operation, SigningKey, Topic};
use serde_json::json;
use stickleback::{
    Admission, MunimentStore, OperationPolicy, OperationProcessor, Reject, StoreTarget,
};
use transport::iroh_transport::{DEFAULT_NETWORK_ID, NetworkId};
use transport::{IrohTransport, Transport};

type Store = MunimentStore<MemoryBackend, ()>;

#[derive(Clone)]
struct AnyAuthor(Topic);

impl OperationPolicy<()> for AnyAuthor {
    type LogId = u64;

    fn admit(&self, _: &Operation<()>) -> Result<Admission<u64>, Reject> {
        Ok(Admission::keep(StoreTarget::new(self.0.clone(), 0)))
    }
}

struct Args {
    seed: u8,
    space: String,
    write: u32,
    expect: usize,
    ticket_out: String,
    peer_ticket: String,
    dial: bool,
    timeout: u64,
    network: NetworkId,
}

fn args() -> Args {
    let mut args = Args {
        seed: 1,
        space: "probe".into(),
        write: 3,
        expect: 6,
        ticket_out: String::new(),
        peer_ticket: String::new(),
        dial: false,
        timeout: 60,
        network: DEFAULT_NETWORK_ID,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().expect("flag value");
        match flag.as_str() {
            "--seed" => args.seed = value().parse().expect("seed"),
            "--space" => args.space = value(),
            "--write" => args.write = value().parse().expect("write"),
            "--expect" => args.expect = value().parse().expect("expect"),
            "--ticket-out" => args.ticket_out = value(),
            "--peer-ticket" => args.peer_ticket = value(),
            "--dial" => args.dial = true,
            "--timeout" => args.timeout = value().parse().expect("timeout"),
            "--network" => args.network = network(&value()),
            other => panic!("unknown flag {other}"),
        }
    }
    args
}

fn emit(value: serde_json::Value) {
    println!("{value}");
}

async fn read_ticket(path: &str) -> String {
    loop {
        if let Ok(ticket) = std::fs::read_to_string(path)
            && !ticket.trim().is_empty()
        {
            return ticket.trim().to_string();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn author(store: &Store, topic: &Topic, key: &SigningKey, count: u32) -> Vec<Operation<()>> {
    let mut backlink: Option<Hash> = None;
    let mut ops = Vec::new();
    for seq in 0..count {
        let payload = format!("probe {seq}");
        let header = Header::<()>::builder()
            .body(payload.as_bytes())
            .seq_num(seq)
            .backlink(backlink)
            .build(key, ());
        let op = Operation {
            hash: header.hash(),
            header,
            body: Some(Body::from_bytes(payload.as_bytes())),
        };
        backlink = Some(op.hash);
        store
            .insert_indexed_operation(topic, &op, &0u64)
            .await
            .expect("store operation");
        ops.push(op);
    }
    ops
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args = args();
    let space = *Hash::digest(args.space.as_bytes()).as_bytes();
    let topic = Topic::from(space);
    let overlay = sync_overlay_topic(space);
    let key = SigningKey::from_bytes(&[args.seed; 32]);

    let carrier = IrohTransport::builder_from_seed_ref(&[args.seed; 32])
        .loopback()
        .network_id(args.network)
        .bind()
        .await
        .expect("bind");
    let transport = IrohOverlay::builder()
        .gossip()
        .mount(Arc::new(carrier))
        .await
        .expect("mount");
    let ticket = transport.ticket().await.expect("ticket");
    std::fs::write(&args.ticket_out, &ticket).expect("write ticket");
    emit(json!({
        "event": "ready",
        "shape": "new",
        "peer": hex(&transport.local_peer_id().to_bytes()),
    }));

    let peer_ticket = read_ticket(&args.peer_ticket).await;
    let peer = if args.dial {
        transport
            .add_peer_ticket(&peer_ticket)
            .await
            .expect("add peer")
    } else {
        transport::parse_ticket(&peer_ticket).expect("ticket").0
    };
    transport
        .set_topics(peer, &[overlay])
        .await
        .expect("set topics");

    let store = Store::new(MemoryBackend::new());
    let processor = OperationProcessor::new(store.clone(), AnyAuthor(topic.clone()));
    let (endpoint, gossip) = transport.sync_parts().expect("gossip on");
    let joined = JoinedSpace::join::<_, u64, _, _>(
        stickleback::lane_id("murm/probe/v1", space),
        store.clone(),
        endpoint,
        gossip,
        space,
        move |op: Operation<()>| {
            let processor = processor.clone();
            async move {
                processor
                    .process(&op)
                    .await
                    .is_ok_and(|outcome| outcome.inserted())
            }
        },
    )
    .await
    .expect("join");
    for op in author(&store, &topic, &key, args.write).await {
        joined.publish(op).expect("publish");
    }

    let started = Instant::now();
    let deadline = Duration::from_secs(args.timeout);
    let mut converged_at = None;
    loop {
        let ops = store.operation_count().await.expect("count");
        let known = transport
            .peers_for_topic(overlay)
            .await
            .expect("known peers");
        let report: Vec<_> = known
            .iter()
            .map(|known| {
                json!({
                    "peer": hex(&known.peer.to_bytes()),
                    "reachable": known.reachable,
                    "bootstrap": known.bootstrap,
                    "connected": known.connected,
                    "on_overlay": known.on_overlay,
                })
            })
            .collect();
        let done = ops >= args.expect;
        if done && converged_at.is_none() {
            converged_at = Some(started.elapsed());
        }
        emit(json!({
            "event": if done { "converged" } else { "state" },
            "ms": started.elapsed().as_millis() as u64,
            "ops": ops,
            "known_peers": report,
        }));
        // Linger after converging so the peer can finish too.
        if let Some(at) = converged_at
            && started.elapsed() > at + Duration::from_secs(3)
        {
            break;
        }
        if converged_at.is_none() && started.elapsed() > deadline {
            emit(json!({ "event": "timeout", "ops": ops }));
            joined.leave();
            transport.close().await.ok();
            std::process::exit(1);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    joined.leave_and_wait().await.ok();
    transport.close().await.ok();
}

fn network(text: &str) -> NetworkId {
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex network id"))
        .collect();
    bytes.try_into().expect("32-byte network id")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

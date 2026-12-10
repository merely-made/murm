// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A peer's stream ids: each taken once, in any order, and a reused one
//! refused on the wire.

use std::sync::Arc;
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::time::timeout;

use super::super::{MUX_PROTOCOL, Mux, MuxStream, Queues, queues};
use super::*;
use crate::security::{PreparedStream, ServiceSecurityPolicy, SetupGate, SetupLimits};
use crate::{Alpn, IngressContext, PeerID, RateClass};

#[test]
fn in_order_ids_are_taken_once() {
    let mut ids = InboundIds::new(1, UNSEEN);
    for id in [1, 3, 5] {
        assert!(ids.take(id));
    }
    for id in [1, 3, 5] {
        assert!(!ids.take(id), "{id} again");
    }
    assert_eq!(ids.held(), 0);
}

#[test]
fn out_of_order_ids_are_taken_once() {
    let mut ids = InboundIds::new(1, UNSEEN);
    assert!(ids.take(9));
    assert_eq!(ids.held(), 4);
    // From the middle of the range first, so it splits.
    for id in [5, 3, 7, 1] {
        assert!(ids.take(id), "{id} first");
        assert!(!ids.take(id), "{id} again");
    }
    assert!(!ids.take(9));
    assert_eq!(ids.held(), 0);
    assert!(ids.take(11));
}

#[test]
fn ids_of_the_other_side_or_the_session_are_refused() {
    let mut dialler = InboundIds::new(1, UNSEEN);
    for id in [0, 2, 4] {
        assert!(!dialler.take(id), "{id}");
    }
    assert!(dialler.take(5));
    assert!(!dialler.take(2), "even below the highest");
    let mut acceptor = InboundIds::new(2, UNSEEN);
    for id in [0, 1, 3] {
        assert!(!acceptor.take(id), "{id}");
    }
    assert!(acceptor.take(2));
}

#[test]
fn past_the_cap_the_smallest_unseen_ids_count_as_used() {
    let mut ids = InboundIds::new(1, 4);
    // 1, 3, 5, 7 and 9 are unseen: one over the cap, so 1 is forgotten.
    assert!(ids.take(11));
    assert_eq!(ids.held(), 4);
    assert!(!ids.take(1));
    for id in [3, 5, 7, 9] {
        assert!(ids.take(id), "{id}");
    }
    assert_eq!(ids.held(), 0);
}

#[test]
fn a_jump_to_the_last_id_keeps_only_the_cap() {
    let mut ids = InboundIds::new(1, UNSEEN);
    assert!(ids.take(u32::MAX));
    assert_eq!(ids.held(), UNSEEN);
    // Kept: the cap's worth just below the highest, `MAX - 2` down to
    // `MAX - 2 * UNSEEN`.
    let lowest = u32::MAX - 2 * UNSEEN as u32;
    assert!(!ids.take(1));
    assert!(!ids.take(lowest - 2));
    assert!(ids.take(lowest));
    assert!(ids.take(u32::MAX - 2));
    assert!(!ids.take(u32::MAX));
    assert_eq!(ids.held(), UNSEEN - 2);
}

// On the wire: a peer that writes yamux frames itself.

const A: &str = "mere/mux-ids-a/v1";
const SYN: u16 = 0x1;
const RST: u16 = 0x8;

fn keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

/// A connection's dialler that writes yamux frames by hand, over the same
/// Noise handshake and declaration a Murm dialler sends.
struct Raw(PreparedStream<DuplexStream>);

impl Raw {
    /// Dial an accepting mux proving `acceptor`.
    async fn dial(mux: &Arc<Mux>, acceptor: PeerID) -> Self {
        let (left, right) = tokio::io::duplex(64 * 1024);
        assert!(Mux::admit(&Arc::downgrade(mux), right));
        let policy = ServiceSecurityPolicy::noise(
            Alpn::new(MUX_PROTOCOL),
            Some(acceptor),
            SetupLimits::default(),
        );
        let (secured, _, guard) = SetupGate::new(1)
            .reserve(&policy)
            .unwrap()
            .noise_initiator(&keypair(50), left)
            .await
            .unwrap();
        guard.admitted().unwrap();
        Self(secured)
    }

    /// Open stream `id` on `A` with its first frame, carrying `mark`.
    async fn open(&mut self, id: u32, mark: u8) {
        let mut body = (A.len() as u16).to_be_bytes().to_vec();
        body.extend_from_slice(A.as_bytes());
        body.push(mark);
        // Version 0, type 0 (data), flags, stream id, length, body.
        let mut frame = vec![0, 0];
        frame.extend_from_slice(&SYN.to_be_bytes());
        frame.extend_from_slice(&id.to_be_bytes());
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&body);
        self.0.write_all(&frame).await.unwrap();
        self.0.flush().await.unwrap();
    }

    /// Read frames until a data frame resets stream `id`, for at most five
    /// seconds.
    async fn reset(&mut self, id: u32) {
        timeout(Duration::from_secs(5), self.read_until_reset(id))
            .await
            .unwrap_or_else(|_| panic!("stream {id} was not reset"));
    }

    async fn read_until_reset(&mut self, id: u32) {
        loop {
            let mut header = [0u8; 12];
            self.0.read_exact(&mut header).await.unwrap();
            let flags = u16::from_be_bytes([header[2], header[3]]);
            let stream = u32::from_be_bytes(header[4..8].try_into().unwrap());
            let length = u32::from_be_bytes(header[8..12].try_into().unwrap());
            if header[1] == 0 {
                let mut body = vec![0u8; length as usize];
                self.0.read_exact(&mut body).await.unwrap();
                if stream == id && flags & RST != 0 {
                    return;
                }
            }
        }
    }
}

/// The next stream on `A`: its yamux id and the byte after its protocol.
async fn next(queues: &Queues) -> (u32, u8, MuxStream) {
    let mut accepted = timeout(Duration::from_secs(5), queues.accept(&Alpn::new(A)))
        .await
        .expect("a stream is queued")
        .unwrap();
    let mark = accepted.stream.read_u8().await.unwrap();
    (accepted.stream.yamux_id(), mark, accepted.stream)
}

/// Layer map phase Once: a stream opened under the id of one both ends have
/// closed is reset and never reaches its protocol's queue, while ids that
/// arrive out of order are each taken.
#[tokio::test]
async fn a_reused_stream_id_is_refused_and_out_of_order_ids_are_not() {
    let (inbound, queues) = queues(vec![Alpn::new(A)], IngressContext::noise());
    let mux = Mux::new(
        Arc::new(keypair(51)),
        inbound,
        Some(RateClass::Constrained),
        SetupLimits::default(),
    );
    let mut raw = Raw::dial(&mux, PeerID::from_public_key(keypair(51).public_key())).await;

    // 3 reaches the wire before 1, as two opens racing to their first
    // write can.
    raw.open(3, 3).await;
    let (id, mark, three) = next(&queues).await;
    assert_eq!((id, mark), (3, 3));
    raw.open(1, 1).await;
    let (id, mark, one) = next(&queues).await;
    assert_eq!((id, mark), (1, 1));

    // Both ends are done with 1: the acceptor drops it, which resets it,
    // and yamux forgets the id.
    drop(one);
    raw.reset(1).await;

    // 1 again: yamux would take it as new; the connection resets it.
    raw.open(1, 11).await;
    raw.reset(1).await;

    // The connection still takes fresh ids, and the next stream queued is
    // 5, not the replay.
    raw.open(5, 5).await;
    let (id, mark, _five) = next(&queues).await;
    assert_eq!((id, mark), (5, 5));
    drop(three);
}

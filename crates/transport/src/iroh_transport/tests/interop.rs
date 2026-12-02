// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Done-conditions 1 and 4: an `IrohTransport` and a `P2pandaTransport` meet
//! on the wire, so nothing on it changed.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{make_inputs, within};
use crate::iroh_transport::network::{DEFAULT_NETWORK_ID, salted_alpn};
use crate::{Alpn, BlobStore, IrohTransport, P2pandaTransport, PeerID, Transport};

/// One of each, loopback, each knowing the other's address, serving `store`.
async fn mixed_pair(
    seeds: (u8, u8),
    alpn: &Alpn,
    stores: (&BlobStore, &BlobStore),
) -> (IrohTransport, PeerID, P2pandaTransport, PeerID) {
    let (iroh_kp, iroh_id) = make_inputs(seeds.0);
    let (panda_kp, panda_id) = make_inputs(seeds.1);
    let iroh = IrohTransport::builder(&iroh_kp)
        .alpns(vec![alpn.clone()])
        .blobs(stores.0)
        .loopback()
        .bind()
        .await
        .unwrap();
    let panda = P2pandaTransport::builder(&panda_kp)
        .alpns(vec![alpn.clone()])
        .blobs(stores.1)
        .loopback()
        .bind()
        .await
        .unwrap();
    iroh.add_peer(panda.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    panda
        .add_peer(iroh.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    (iroh, iroh_id, panda, panda_id)
}

/// One round trip from `from` to `to`, checking the authenticated peer.
async fn round_trip<A: Transport, B: Transport>(
    from: &A,
    to: &B,
    alpn: &Alpn,
    payload: &[u8],
) -> crate::AcceptedSession<B::Stream> {
    let (mut dialled, accepted) = within("round trip", Duration::from_secs(10), async {
        let mut stream = from
            .connect(to.local_peer_id(), alpn.clone())
            .await
            .unwrap();
        stream.write_all(payload).await.unwrap();
        stream.flush().await.unwrap();
        (stream, to.accept(alpn.clone()).await.unwrap())
    })
    .await;
    let mut accepted = accepted;
    assert_eq!(accepted.peer, Some(from.local_peer_id()));
    let mut buf = vec![0; payload.len()];
    accepted.stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(buf, payload);
    accepted.stream.write_all(b"ok").await.unwrap();
    accepted.stream.flush().await.unwrap();
    let mut reply = [0; 2];
    dialled.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ok");
    accepted
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iroh_and_p2panda_carriers_exchange_bytes_both_ways() {
    let alpn = Alpn::new("mere/test/interop/v1");
    let stores = (BlobStore::new(), BlobStore::new());
    let (iroh, _, panda, _) = mixed_pair((180, 181), &alpn, (&stores.0, &stores.1)).await;
    round_trip(&iroh, &panda, &alpn, b"iroh to p2panda").await;
    round_trip(&panda, &iroh, &alpn, b"p2panda to iroh").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iroh_and_p2panda_carriers_fetch_blobs_both_ways() {
    let alpn = Alpn::new("mere/test/interop/v1");
    let (iroh_store, panda_store) = (BlobStore::new(), BlobStore::new());
    let (iroh, iroh_id, panda, panda_id) =
        mixed_pair((182, 183), &alpn, (&iroh_store, &panda_store)).await;
    let on_iroh = iroh_store
        .put_bytes(&b"held by the iroh carrier"[..])
        .await
        .unwrap();
    let on_panda = panda_store
        .put_bytes(&b"held by the p2panda carrier"[..])
        .await
        .unwrap();
    within(
        "iroh fetches",
        Duration::from_secs(10),
        iroh_store.fetch_from(&iroh, panda_id, on_panda),
    )
    .await
    .expect("iroh fetches from p2panda");
    within(
        "p2panda fetches",
        Duration::from_secs(10),
        panda_store.fetch_from(&panda, iroh_id, on_iroh),
    )
    .await
    .expect("p2panda fetches from iroh");
    assert_eq!(
        iroh_store.get_bytes(on_panda).await.unwrap().as_ref(),
        b"held by the p2panda carrier"
    );
    assert_eq!(
        panda_store.get_bytes(on_iroh).await.unwrap().as_ref(),
        b"held by the iroh carrier"
    );
}

/// Done-condition 4 on the wire: the TLS ALPN p2panda-net negotiated for a
/// Mere protocol is this crate's salt of it on the default network.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_negotiated_alpn_is_the_salt_p2panda_sends() {
    let alpn = Alpn::new("mere/test/salt/v1");
    let stores = (BlobStore::new(), BlobStore::new());
    let (iroh, _, panda, _) = mixed_pair((184, 185), &alpn, (&stores.0, &stores.1)).await;
    let at_iroh = round_trip(&panda, &iroh, &alpn, b"salt").await;
    let at_panda = round_trip(&iroh, &panda, &alpn, b"salt").await;
    let salted = salted_alpn(alpn.as_bytes(), &DEFAULT_NETWORK_ID);
    assert_eq!(at_iroh.stream._connection.alpn(), salted.as_slice());
    assert_eq!(at_panda.stream._connection.alpn(), salted.as_slice());
    assert_eq!(DEFAULT_NETWORK_ID, p2panda_net::DEFAULT_NETWORK_ID);
}

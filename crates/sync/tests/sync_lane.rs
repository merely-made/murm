// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Catch-up sync through the shared setup gate, one test per carrier.
//!
//! Each pairs two in-process peers holding different halves of one log set and
//! requires both to end with all of it. Memory and Reticulum run Noise over the
//! carrier's stream, TCP runs Noise over a loopback socket, and iroh runs
//! native iroh security. Reticulum is behind its own feature.

#![cfg(feature = "sync-lane")]

mod support;

use std::time::Duration;

use murm_sync::sync_lane::SyncLaneError;
use murm_sync::{StreamSession, StreamSyncLimits, StreamSyncOutcome};
use p2panda_core::{SigningKey, Topic};
use transport::memory::MemoryTransport;
use transport::{Alpn, IngressContext, Transport};

use support::*;

#[tokio::test]
async fn memory_peers_converge_through_the_gate() {
    let (left, right) = halves().await;
    let (dialer_key, server_key) = (key(1), key(2));
    let (mem_a, mem_b) = MemoryTransport::pair(id_of(&key(11)), id_of(&key(12)));
    let (server_lane, dial_lane) = (lane(), lane());

    let server = async {
        let accepted = mem_b.accept(Alpn::new(PROTOCOL)).await.unwrap();
        server_lane
            .serve_noise_accepted(&server_key, accepted, |_| true, right.session())
            .await
    };
    let dial = dial_lane.dial_noise(
        &mem_a,
        mem_b.local_peer_id(),
        &dialer_key,
        id_of(&server_key),
        left.session(),
    );
    let (served, dialed) = tokio::join!(server, dial);
    let (served, dialed) = (done(served), done(dialed));
    assert_eq!((dialed.accepted, served.accepted), (2, 3));
    converged(&left, &right).await;

    let stats = server_lane.stats();
    assert_eq!((stats.admitted, stats.pending), (1, 0));
}

#[tokio::test]
async fn noise_over_loopback_tcp_converges_from_an_explicit_address() {
    let (left, right) = halves().await;
    let (dialer_key, server_key) = (key(3), key(4));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_lane, dial_lane) = (lane(), lane());

    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        server_lane
            .serve_noise(
                &server_key,
                tcp,
                &IngressContext::noise(),
                |_| true,
                right.session(),
            )
            .await
    };
    let dial = dial_lane.dial_noise_tcp(addr, &dialer_key, id_of(&server_key), left.session());
    let (served, dialed) = tokio::join!(server, dial);
    assert_eq!((done(dialed).accepted, done(served).accepted), (2, 3));
    converged(&left, &right).await;
}

#[tokio::test]
async fn an_unexpected_responder_key_is_refused_before_any_sync() {
    let (left, right) = halves().await;
    let (dialer_key, server_key, wrong) = (key(5), key(6), key(7));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_lane, dial_lane) = (lane(), lane());

    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        server_lane
            .serve_noise(
                &server_key,
                tcp,
                &IngressContext::noise(),
                |_| true,
                right.session(),
            )
            .await
    };
    let dial = dial_lane.dial_noise_tcp(addr, &dialer_key, id_of(&wrong), left.session());
    let (_, dialed) = tokio::join!(server, dial);
    assert!(matches!(dialed, Err(SyncLaneError::Setup(_))), "{dialed:?}");
    assert_eq!((left.count().await, right.count().await), (3, 2));
}

#[tokio::test]
async fn the_owner_rule_refuses_an_authenticated_peer() {
    let (left, right) = halves().await;
    let (dialer_key, server_key) = (key(8), key(9));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_lane, dial_lane) = (lane(), lane());

    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        server_lane
            .serve_noise(
                &server_key,
                tcp,
                &IngressContext::noise(),
                |_| false,
                right.session(),
            )
            .await
    };
    let dial = dial_lane.dial_noise_tcp(addr, &dialer_key, id_of(&server_key), left.session());
    let (served, _) = tokio::join!(server, dial);
    assert!(matches!(served, Err(SyncLaneError::Refused)), "{served:?}");
    assert_eq!(right.count().await, 2);
    assert_eq!(server_lane.stats().admission_refused, 1);
}

#[tokio::test]
async fn an_out_of_policy_operation_is_declined_over_noise() {
    let topic = Topic::random();
    let (ada, outsider) = (SigningKey::generate(), SigningKey::generate());
    let honest = Peer::new(&topic, &[&ada]);
    let hostile = Peer::new(&topic, &[&ada, &outsider]);
    hostile.author(&ada, 1).await;
    hostile.author(&outsider, 2).await;

    let (dialer_key, server_key) = (key(13), key(14));
    let (mem_a, mem_b) = MemoryTransport::pair(id_of(&key(15)), id_of(&key(16)));
    let (server_lane, dial_lane) = (lane(), lane());
    let server = async {
        let accepted = mem_b.accept(Alpn::new(PROTOCOL)).await.unwrap();
        server_lane
            .serve_noise_accepted(&server_key, accepted, |_| true, honest.session())
            .await
    };
    let dial = dial_lane.dial_noise(
        &mem_a,
        mem_b.local_peer_id(),
        &dialer_key,
        id_of(&server_key),
        hostile.session(),
    );
    let (served, _) = tokio::join!(server, dial);
    let served = done(served);
    assert_eq!((served.accepted, served.declined), (1, 2));
    assert_eq!(honest.count().await, 1);
}

#[cfg(feature = "reticulum")]
mod reticulum {
    use transport::{ReticulumInterface, ReticulumTransport};

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn reticulum_peers_converge_through_the_gate() {
        let (left, right) = halves().await;
        let alpn = Alpn::new(PROTOCOL);
        let port = 47_861u16;
        let (server_kp, client_kp) = (key(21), key(22));
        let (dialer_key, server_key) = (key(23), key(24));

        let server_t = ReticulumTransport::builder(&server_kp)
            .network_stamps(transport::NetworkStampPolicy::rns_1_6_0())
            .alpns(vec![alpn.clone()])
            .interfaces(vec![ReticulumInterface::TcpServer {
                bind: format!("127.0.0.1:{port}").parse().unwrap(),
            }])
            .announce_interval(Duration::from_millis(500))
            .bind()
            .await
            .expect("bind server");
        let client_t = ReticulumTransport::builder(&client_kp)
            .network_stamps(transport::NetworkStampPolicy::rns_1_6_0())
            .alpns(vec![alpn.clone()])
            .interfaces(vec![ReticulumInterface::TcpClient {
                addr: format!("127.0.0.1:{port}").parse().unwrap(),
            }])
            .announce_interval(Duration::from_millis(500))
            .connect_timeout(Duration::from_secs(20))
            .bind()
            .await
            .expect("bind client");
        let server_peer = server_t.local_peer_id();
        let (server_lane, dial_lane) = (lane(), lane());

        let server = async {
            let accepted =
                tokio::time::timeout(Duration::from_secs(25), server_t.accept(alpn.clone()))
                    .await
                    .expect("accept timed out")
                    .expect("accept");
            server_lane
                .serve_noise_accepted(&server_key, accepted, |_| true, right.session())
                .await
        };
        let dial = dial_lane.dial_noise(
            &client_t,
            server_peer,
            &dialer_key,
            id_of(&server_key),
            left.session(),
        );
        let (served, dialed) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(server, dial)
        })
        .await
        .expect("reticulum sync timed out");
        assert_eq!((done(dialed).accepted, done(served).accepted), (2, 3));
        converged(&left, &right).await;
    }
}

mod iroh_carrier {
    use transport::IrohTransport;

    use super::*;

    // The client holds its FIN until the holder's session has returned. This is
    // the ordering hit by an empty reader catching up from a multi-edition log.
    struct FinishHolder(tokio::sync::oneshot::Sender<()>);

    impl StreamSession for FinishHolder {
        async fn run<S>(
            self,
            mut stream: S,
            _limits: StreamSyncLimits,
        ) -> Result<StreamSyncOutcome, murm_sync::StreamSyncError>
        where
            S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            assert_eq!(stream.read_u8().await.unwrap(), 1);
            stream.write_u8(2).await.unwrap();
            stream.shutdown().await.unwrap();
            self.0.send(()).unwrap();
            Ok(StreamSyncOutcome::default())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_holder_waits_for_the_readers_final_close() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let alpn = Alpn::new(PROTOCOL);
        let holder = IrohTransport::builder_from_seed_ref(&[36; 32])
            .loopback()
            .alpns(vec![alpn.clone()])
            .bind()
            .await
            .unwrap();
        let reader = IrohTransport::builder_from_seed_ref(&[37; 32])
            .loopback()
            .bind()
            .await
            .unwrap();
        reader
            .add_peer(holder.endpoint_addr().await.unwrap())
            .await
            .unwrap();
        let (finished, holder_finished) = tokio::sync::oneshot::channel();
        let serve = async {
            let accepted = holder.accept(alpn.clone()).await.unwrap();
            lane()
                .serve_native(accepted, |_| true, FinishHolder(finished))
                .await
                .unwrap();
        };
        let read = async {
            let mut stream = reader
                .connect(holder.local_peer_id(), alpn.clone())
                .await
                .unwrap();
            stream.write_u8(1).await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 2);
            holder_finished.await.unwrap();
            stream.shutdown().await.expect("reader FIN acknowledged");
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::pin!(serve);
            tokio::select! {
                biased;
                () = &mut serve => panic!("holder released the connection before the reader closed"),
                () = read => {}
            }
            serve.await;
        }).await.expect("release sync close timed out");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn iroh_peers_converge_through_native_security() {
        let (left, right) = halves().await;
        let alpn = Alpn::new(PROTOCOL);
        let build = |seed: u8| {
            let alpn = alpn.clone();
            async move {
                IrohTransport::builder_from_seed_ref(&[seed; 32])
                    .loopback()
                    .alpns(vec![alpn])
                    .bind()
                    .await
                    .expect("bind")
            }
        };
        let (client, server) = (build(31).await, build(32).await);
        let (client_addr, server_addr) = (
            client.endpoint_addr().await.unwrap(),
            server.endpoint_addr().await.unwrap(),
        );
        client.add_peer(server_addr).await.unwrap();
        server.add_peer(client_addr).await.unwrap();
        let server_peer = server.local_peer_id();
        let (server_lane, dial_lane) = (lane(), lane());

        let serving = async {
            let accepted = server.accept(alpn.clone()).await.unwrap();
            server_lane
                .serve_native(accepted, |_| true, right.session())
                .await
        };
        let dialing = dial_lane.dial_native(&client, server_peer, left.session());
        let (served, dialed) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(serving, dialing)
        })
        .await
        .expect("iroh sync timed out");
        assert_eq!((done(dialed).accepted, done(served).accepted), (2, 3));
        converged(&left, &right).await;
    }
}

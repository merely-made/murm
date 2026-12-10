// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A fixed bind port: kept across a restart, and a taken port is an error.

use std::collections::BTreeSet;
use std::net::{SocketAddr, UdpSocket};

use super::tests::make_inputs;
use super::*;
use crate::BindIps;

/// A UDP port free on loopback right now.
fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn bind_on(seed: u8, port: Option<u16>) -> Result<IrohTransport, TransportError> {
    let (kp, _) = make_inputs(seed);
    IrohTransport::builder(&kp)
        .loopback()
        .bind_port(port)
        .bind()
        .await
}

fn ports(transport: &IrohTransport) -> BTreeSet<u16> {
    transport
        .bound_sockets()
        .iter()
        .map(SocketAddr::port)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fixed_port_is_the_listen_port_on_both_families() {
    let port = free_port();
    let transport = bind_on(51, Some(port)).await.expect("bind");
    let sockets = transport.bound_sockets();
    assert!(sockets.iter().any(SocketAddr::is_ipv4));
    // IPv6 exactly where this host has it; without it the bind is IPv4 alone.
    assert_eq!(
        sockets.iter().any(SocketAddr::is_ipv6),
        BindIps::LOOPBACK.v6_available()
    );
    assert_eq!(ports(&transport), BTreeSet::from([port]));
    let addr = transport.endpoint_addr().await.unwrap();
    let advertised: BTreeSet<u16> = addr.ip_addrs().map(SocketAddr::port).collect();
    assert_eq!(advertised, BTreeSet::from([port]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_port_still_lets_the_system_choose() {
    let transport = bind_on(52, None).await.expect("bind");
    assert!(!ports(&transport).contains(&0));
    let families = 1 + usize::from(BindIps::LOOPBACK.v6_available());
    assert_eq!(ports(&transport).len(), families, "one port per family");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_on_the_same_port_keeps_the_address() {
    let port = free_port();
    let first = bind_on(53, Some(port)).await.expect("first bind");
    let before = first.endpoint_addr().await.unwrap();
    first.close().await.unwrap();
    drop(first);
    // iroh frees its sockets asynchronously once the last endpoint clone
    // drops; a rebind can race that for about 100 ms.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let second = loop {
        match bind_on(53, Some(port)).await {
            Ok(transport) => break transport,
            Err(error) if std::time::Instant::now() < deadline => {
                tracing::debug!(?error, "rebind raced socket release; retrying");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            },
            Err(error) => panic!("rebind: {error:?}"),
        }
    };
    let after = second.endpoint_addr().await.unwrap();
    assert_eq!(before.id, after.id);
    assert_eq!(
        before.ip_addrs().collect::<BTreeSet<_>>(),
        after.ip_addrs().collect::<BTreeSet<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_in_use_is_an_error_not_a_fallback() {
    let port = free_port();
    let _held = bind_on(54, Some(port)).await.expect("first bind");
    let error = bind_on(55, Some(port))
        .await
        .expect_err("second bind fails");
    let TransportError::Backend(message) = error else {
        panic!("expected a backend error, got {error:?}");
    };
    assert!(message.contains(&format!("bind port {port}")), "{message}");
}

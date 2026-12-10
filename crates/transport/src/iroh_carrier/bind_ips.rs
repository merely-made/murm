// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Where an iroh endpoint's sockets bind (long-runs D1).
//!
//! A real run binds every interface, which is how a LAN or relay peer reaches
//! it. A single-host test binds loopback: Windows adds a rule once per new
//! executable that listens on TCP off loopback or whose socket hears the LAN
//! (long-runs D12), and every test build is a new executable.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV6, UdpSocket};

/// The addresses the endpoint binds its IPv4 and IPv6 sockets to, port chosen
/// by the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindIps {
    /// The IPv4 socket's address.
    pub v4: Ipv4Addr,
    /// The IPv6 socket's address.
    pub v6: Ipv6Addr,
}

impl BindIps {
    /// Every interface: the default, and what a real run uses.
    pub const WILDCARD: Self = Self {
        v4: Ipv4Addr::UNSPECIFIED,
        v6: Ipv6Addr::UNSPECIFIED,
    };

    /// `127.0.0.1` and `::1`: single-host tests and fixtures.
    pub const LOOPBACK: Self = Self {
        v4: Ipv4Addr::LOCALHOST,
        v6: Ipv6Addr::LOCALHOST,
    };

    /// Whether both sockets stay on this machine.
    pub fn is_loopback(&self) -> bool {
        self.v4.is_loopback() && self.v6.is_loopback()
    }

    /// Whether this host can open a UDP socket at the IPv6 address, on a
    /// port the system chooses. False where the kernel has no IPv6 (some
    /// containers, a host started with it off) or the address is not
    /// assigned. The endpoint then binds IPv4 alone; with it true the IPv6
    /// socket is required, so a fixed port in use still fails the bind.
    pub fn v6_available(&self) -> bool {
        UdpSocket::bind(SocketAddrV6::new(self.v6, 0, 0, 0)).is_ok()
    }
}

impl Default for BindIps {
    fn default() -> Self {
        Self::WILDCARD
    }
}

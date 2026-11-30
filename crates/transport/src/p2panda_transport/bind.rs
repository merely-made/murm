// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Where the endpoint's sockets bind (long-runs D1).
//!
//! A real run binds every interface, which is how a LAN or relay peer reaches
//! it. A single-host test binds loopback: Windows adds a rule once per new
//! executable that listens on TCP off loopback or whose socket hears the LAN
//! (long-runs D12), and every test build is a new executable.

use std::net::{Ipv4Addr, Ipv6Addr};

use p2panda_net::iroh_endpoint::IrohConfig;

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
}

impl Default for BindIps {
    fn default() -> Self {
        Self::WILDCARD
    }
}

/// p2panda's endpoint config for `bind`, everything else at p2panda's default.
/// A loopback endpoint has no gateway to map, and UPnP's gateway search would
/// bind a socket on every interface, so the portmapper goes off with it.
pub(super) fn iroh_config(bind: BindIps) -> IrohConfig {
    IrohConfig {
        bind_ip_v4: bind.v4,
        bind_ip_v6: bind.v6,
        portmapper: !bind.is_loopback(),
        ..IrohConfig::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{P2pandaHostPolicy, P2pandaTransport};

    /// A real run binds every interface unless someone asks otherwise: the
    /// builder, the host policy and the config handed to p2panda all say so.
    #[test]
    fn a_real_run_binds_the_wildcard_by_default() {
        assert_eq!(BindIps::default(), BindIps::WILDCARD);
        let builder = P2pandaTransport::builder_from_seed_ref(&[1; 32]);
        assert_eq!(builder.bind, BindIps::WILDCARD);
        assert_eq!(P2pandaHostPolicy::default().bind, BindIps::WILDCARD);
        let config = iroh_config(builder.bind);
        assert_eq!(config.bind_ip_v4, Ipv4Addr::UNSPECIFIED);
        assert_eq!(config.bind_ip_v6, Ipv6Addr::UNSPECIFIED);
        assert!(config.portmapper, "a wildcard bind keeps the portmapper on");
        assert_eq!(config, IrohConfig::default());
    }

    #[test]
    fn loopback_is_both_families_with_the_portmapper_off() {
        assert!(BindIps::LOOPBACK.is_loopback());
        assert!(!BindIps::WILDCARD.is_loopback());
        let config = iroh_config(BindIps::LOOPBACK);
        assert_eq!(config.bind_ip_v4, Ipv4Addr::LOCALHOST);
        assert_eq!(config.bind_ip_v6, Ipv6Addr::LOCALHOST);
        assert!(
            !config.portmapper,
            "a loopback bind turns the portmapper off"
        );
        assert_eq!(
            IrohConfig {
                bind_ip_v4: Ipv4Addr::UNSPECIFIED,
                bind_ip_v6: Ipv6Addr::UNSPECIFIED,
                portmapper: true,
                ..config
            },
            IrohConfig::default()
        );
    }
}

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

use p2panda_net::iroh_endpoint::IrohConfig;

pub use crate::iroh_carrier::BindIps;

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
    use std::net::{Ipv4Addr, Ipv6Addr};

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

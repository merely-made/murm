// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

use crate::TransportError;
use netdev::ipnet::IpNet;
use std::net::IpAddr;

#[derive(Clone, Copy)]
pub(super) struct Lan(pub(super) IpNet);

fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private(),
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

impl Lan {
    pub(super) fn local(ip: IpAddr, has_discovery: bool) -> Result<Self, TransportError> {
        if has_discovery {
            return Err(TransportError::Backend(
                "LAN-only forbids relays and extra address lookups".into(),
            ));
        }
        if private(ip) {
            if let Some(net) = netdev::get_interfaces()
                .into_iter()
                .flat_map(|interface| interface.ip_addrs_with_prefix())
                .filter(|net| net.addr() == ip && net.prefix_len() > 0)
                .max_by_key(IpNet::prefix_len)
            {
                return Ok(Self(net));
            }
        }
        Err(TransportError::Backend(
            "LAN-only requires an assigned private IP with a known prefix".into(),
        ))
    }

    pub(super) fn validate(self, addr: &iroh::EndpointAddr) -> Result<(), TransportError> {
        if addr.ip_addrs().count() != addr.addrs.len()
            || addr
                .ip_addrs()
                .any(|a| !private(a.ip()) || !self.0.contains(&a.ip()))
        {
            return Err(TransportError::Backend(
                "LAN-only address outside the selected network".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iroh_transport::IrohTransport;

    #[tokio::test]
    async fn lan_only_rejects_unsafe_binds_and_discovery_in_either_order() {
        let builder = || IrohTransport::builder_from_seed_ref(&[7; 32]);
        for ip in ["0.0.0.0", "::", "127.0.0.1", "192.0.2.1", "2001:db8::1"] {
            assert!(
                builder()
                    .lan_only(ip.parse().unwrap())
                    .bind()
                    .await
                    .is_err()
            );
        }
        let ip = "10.1.2.3".parse().unwrap();
        for bound in [
            builder()
                .lan_only(ip)
                .relay_url("https://example.invalid".parse().unwrap()),
            builder()
                .address_lookup(iroh::address_lookup::memory::MemoryLookup::new())
                .lan_only(ip),
        ] {
            assert!(
                matches!(bound.bind().await, Err(TransportError::Backend(e)) if e.contains("forbids"))
            );
        }
    }

    #[test]
    fn lan_only_rejects_mixed_tickets_and_off_link_private_ips() {
        let lan = Lan("10.1.2.3/22".parse().unwrap());
        let addr = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[4; 32]).public())
            .with_ip_addr("10.1.0.8:9".parse().unwrap());
        lan.validate(&addr).unwrap();
        for ip in ["10.1.4.1:9", "127.0.0.1:9", "192.0.2.1:9", "[fd00::4]:9"] {
            assert!(
                lan.validate(&addr.clone().with_ip_addr(ip.parse().unwrap()))
                    .is_err()
            );
        }
        assert!(
            lan.validate(&addr.with_relay_url("https://example.invalid".parse().unwrap()))
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "binds the assigned private address in MURM_TEST_LAN_IP"]
    async fn lan_only_binds_one_socket_and_advertises_only_it() {
        let ip = std::env::var("MURM_TEST_LAN_IP").unwrap().parse().unwrap();
        let node = IrohTransport::builder_from_seed_ref(&[7; 32])
            .lan_only(ip)
            .bind_ips(crate::iroh_carrier::BindIps::WILDCARD)
            .bind()
            .await
            .unwrap();
        let sockets = node.endpoint().bound_sockets();
        assert_eq!(sockets.len(), 1);
        assert_eq!(sockets[0].ip(), ip);
        let addr = node.endpoint_addr().await.unwrap();
        assert_eq!(addr.addrs.len(), 1);
        assert_eq!(addr.ip_addrs().next(), Some(&sockets[0]));
        let outside = addr.with_ip_addr("192.0.2.1:1".parse().unwrap());
        assert!(node.add_peer(outside.clone()).await.is_err());
        assert!(node.connect_addr(outside, b"probe", None).await.is_err());
        node.close().await.unwrap();
    }
}

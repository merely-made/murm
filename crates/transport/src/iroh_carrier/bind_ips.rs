use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV6, UdpSocket};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindIps {
    pub v4: Ipv4Addr,
    pub v6: Ipv6Addr,
}

impl BindIps {
    pub const WILDCARD: Self = Self {
        v4: Ipv4Addr::UNSPECIFIED,
        v6: Ipv6Addr::UNSPECIFIED,
    };

    pub const LOOPBACK: Self = Self {
        v4: Ipv4Addr::LOCALHOST,
        v6: Ipv6Addr::LOCALHOST,
    };

    pub fn is_loopback(&self) -> bool {
        self.v4.is_loopback() && self.v6.is_loopback()
    }

    pub fn v6_available(&self) -> bool {
        UdpSocket::bind(SocketAddrV6::new(self.v6, 0, 0, 0)).is_ok()
    }
}

impl Default for BindIps {
    fn default() -> Self {
        Self::WILDCARD
    }
}

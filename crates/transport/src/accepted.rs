use crate::{Alpn, PeerID};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransportKind {
    Memory,
    Iroh,
    Reticulum,
    Noise,
    WebRtc,
    InProcess,
    Unreported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RateClass {
    Narrowband,
    Constrained,
    Broadband,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resolution {
    NetworkAddress,
    MeshPseudonym,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IngressInterfaceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngressContext {
    pub transport: TransportKind,
    pub interface: Option<IngressInterfaceId>,
    pub link: Option<[u8; 16]>,
    pub reliable: Option<bool>,
    pub frame_ceiling: Option<u32>,
    pub rate: Option<RateClass>,
    pub metered: Option<bool>,
    pub resolution: Option<Resolution>,
}

impl IngressContext {
    pub fn bare(transport: TransportKind) -> Self {
        Self {
            transport,
            interface: None,
            link: None,
            reliable: None,
            frame_ceiling: None,
            rate: None,
            metered: None,
            resolution: None,
        }
    }

    pub fn memory() -> Self {
        Self::bare(TransportKind::Memory)
            .with_reliable(true)
            .with_resolution(Resolution::Hidden)
    }

    pub fn iroh() -> Self {
        Self::bare(TransportKind::Iroh)
            .with_reliable(true)
            .with_resolution(Resolution::NetworkAddress)
    }

    pub fn noise() -> Self {
        Self::bare(TransportKind::Noise)
            .with_reliable(true)
            .with_resolution(Resolution::NetworkAddress)
    }

    pub fn reticulum(interface: IngressInterfaceId, link: [u8; 16]) -> Self {
        Self {
            interface: Some(interface),
            link: Some(link),
            ..Self::bare(TransportKind::Reticulum)
        }
    }

    pub fn in_process(shared_link: [u8; 16]) -> Self {
        Self {
            link: Some(shared_link),
            ..Self::bare(TransportKind::InProcess)
        }
        .with_reliable(true)
        .with_resolution(Resolution::Hidden)
    }

    pub fn webrtc(shared_link: [u8; 16]) -> Self {
        Self {
            link: Some(shared_link),
            ..Self::bare(TransportKind::WebRtc)
        }
    }

    #[must_use]
    pub fn with_reliable(mut self, reliable: bool) -> Self {
        self.reliable = Some(reliable);
        self
    }

    #[must_use]
    pub fn with_frame_ceiling(mut self, bytes: u32) -> Self {
        self.frame_ceiling = Some(bytes);
        self
    }

    #[must_use]
    pub fn with_rate(mut self, rate: RateClass) -> Self {
        self.rate = Some(rate);
        self
    }

    #[must_use]
    pub fn with_metered(mut self, metered: bool) -> Self {
        self.metered = Some(metered);
        self
    }

    #[must_use]
    pub fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = Some(resolution);
        self
    }

    pub fn may_drop(&self) -> bool {
        self.reliable == Some(false)
    }
}

#[derive(Debug)]
pub struct AcceptedSession<S> {
    pub stream: S,
    pub protocol: Alpn,
    pub peer: Option<PeerID>,
    pub ingress: IngressContext,
}

impl<S> AcceptedSession<S> {
    pub fn new(stream: S, protocol: Alpn, peer: Option<PeerID>, ingress: IngressContext) -> Self {
        Self {
            stream,
            protocol,
            peer,
            ingress,
        }
    }

    pub fn is_transport_authenticated(&self) -> bool {
        self.peer.is_some()
    }

    pub fn into_stream(self) -> S {
        self.stream
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> PeerID {
        use identity::{IdentityProvider, InMemoryProvider};
        PeerID::from_public_key(InMemoryProvider::from_seed([7; 32]).master_public_key())
    }

    #[test]
    fn authenticated_only_when_a_peer_is_present() {
        let authed = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            Some(peer()),
            IngressContext::iroh(),
        );
        assert!(authed.is_transport_authenticated());

        let anonymous = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            None,
            IngressContext::reticulum(IngressInterfaceId(3), [0xab; 16]),
        );
        assert!(
            !anonymous.is_transport_authenticated(),
            "a transport that cannot identify its initiator must not look authenticated"
        );
    }

    #[test]
    fn in_process_context_carries_the_link_and_nothing_else() {
        let ctx = IngressContext::in_process([2u8; 16]);
        assert_eq!(ctx.transport, TransportKind::InProcess);
        assert_eq!(ctx.interface, None);
        assert_eq!(ctx.link, Some([2u8; 16]));
    }

    #[test]
    fn reticulum_context_carries_interface_and_link() {
        let ctx = IngressContext::reticulum(IngressInterfaceId(9), [1u8; 16]);
        assert_eq!(ctx.transport, TransportKind::Reticulum);
        assert_eq!(ctx.interface, Some(IngressInterfaceId(9)));
        assert_eq!(ctx.link, Some([1u8; 16]));
    }

    #[test]
    fn bare_contexts_have_no_bearer_detail() {
        for ctx in [IngressContext::memory(), IngressContext::iroh()] {
            assert!(ctx.interface.is_none());
            assert!(ctx.link.is_none());
        }
        assert_eq!(IngressContext::memory().transport, TransportKind::Memory);
        assert_eq!(IngressContext::iroh().transport, TransportKind::Iroh);
    }

    #[test]
    fn a_webrtc_session_reports_no_transport_authentication() {
        let session = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            None,
            IngressContext::webrtc([0x42; 16]),
        );
        assert!(
            !session.is_transport_authenticated(),
            "the WebRTC carrier authenticates no initiator"
        );
        assert_eq!(session.peer, None);
    }

    #[test]
    fn carrier_facts_are_absent_unless_a_carrier_reports_them() {
        let bare = IngressContext::bare(TransportKind::Unreported);
        assert_eq!(
            (bare.reliable, bare.frame_ceiling, bare.rate, bare.metered),
            (None, None, None, None)
        );
        assert!(!bare.may_drop(), "unknown is not unreliable");
        let reticulum = IngressContext::reticulum(IngressInterfaceId(1), [0; 16]);
        assert_eq!(reticulum.reliable, None);
        assert_eq!(IngressContext::webrtc([0; 16]).reliable, None);
        for ctx in [
            IngressContext::memory(),
            IngressContext::iroh(),
            IngressContext::noise(),
            IngressContext::in_process([0; 16]),
        ] {
            assert_eq!(ctx.reliable, Some(true));
            assert_eq!(ctx.rate, None);
            assert_eq!(ctx.metered, None);
        }
        let radio = reticulum
            .with_reliable(false)
            .with_rate(RateClass::Narrowband)
            .with_frame_ceiling(255)
            .with_metered(false);
        assert!(radio.may_drop());
        assert_eq!(radio.rate, Some(RateClass::Narrowband));
        assert_eq!(radio.frame_ceiling, Some(255));
        assert_eq!(radio.metered, Some(false));
    }

    #[test]
    fn each_context_reports_what_the_other_side_learns_or_nothing() {
        use Resolution::{Hidden, NetworkAddress};
        assert_eq!(IngressContext::iroh().resolution, Some(NetworkAddress));
        assert_eq!(IngressContext::noise().resolution, Some(NetworkAddress));
        assert_eq!(IngressContext::memory().resolution, Some(Hidden));
        assert_eq!(IngressContext::in_process([0; 16]).resolution, Some(Hidden));
        for unknown in [
            IngressContext::bare(TransportKind::Unreported),
            IngressContext::bare(TransportKind::Reticulum),
            IngressContext::reticulum(IngressInterfaceId(1), [0; 16]),
            IngressContext::webrtc([0; 16]),
        ] {
            assert_eq!(unknown.resolution, None, "unknown is not a value");
        }
        let hidden = IngressContext::noise().with_resolution(Hidden);
        assert_eq!(hidden.resolution, Some(Hidden));
        assert!(NetworkAddress < Resolution::MeshPseudonym);
        assert!(Resolution::MeshPseudonym < Hidden);
    }

    #[test]
    fn webrtc_context_carries_the_link_and_no_interface() {
        let ctx = IngressContext::webrtc([2u8; 16]);
        assert_eq!(ctx.transport, TransportKind::WebRtc);
        assert_eq!(ctx.interface, None);
        assert_eq!(ctx.link, Some([2u8; 16]));
    }
}

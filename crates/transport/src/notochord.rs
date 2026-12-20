use notochord::{CarrierKind, IngressFacts, ProofBinding, SessionFacts};

use crate::{AcceptedSession, Alpn, OutboundSession, PeerID, TransportKind};

fn carrier_of(transport: TransportKind) -> CarrierKind {
    match transport {
        TransportKind::Memory => CarrierKind::Memory,
        TransportKind::Iroh => CarrierKind::Iroh,
        TransportKind::Reticulum => CarrierKind::Reticulum,
        TransportKind::Noise => CarrierKind::Other,
        TransportKind::WebRtc => CarrierKind::Other,
        TransportKind::InProcess => CarrierKind::Other,
        TransportKind::Unreported => CarrierKind::Other,
    }
}

impl<S> AcceptedSession<S> {
    pub fn session_facts(&self) -> SessionFacts {
        SessionFacts {
            protocol: self.protocol.as_bytes().to_vec(),
            transport: carrier_of(self.ingress.transport),
            authenticated_initiator: self.peer.map(|peer| peer.to_bytes()),
            ingress: IngressFacts {
                local_interface: self.ingress.interface.map(|iface| iface.0),
                shared_link: self.ingress.link,
            },
        }
    }

    pub fn into_session(self) -> (S, SessionFacts) {
        let facts = self.session_facts();
        (self.stream, facts)
    }
}

impl<S> OutboundSession<S> {
    pub fn proof_binding(&self) -> ProofBinding {
        ProofBinding::initiator(
            self.protocol.as_bytes().to_vec(),
            self.authenticated_initiator.map(|peer| peer.to_bytes()),
            self.shared_link,
        )
    }
}

#[cfg(feature = "noise")]
impl crate::noise::NoiseSessionFacts {
    pub fn secure_channel_facts(&self) -> notochord::SecureChannelFacts {
        let handshake = self.handshake();
        notochord::SecureChannelFacts::new(
            handshake.profile(),
            handshake.version(),
            handshake.handshake_hash().to_vec(),
            handshake.initiator().to_bytes(),
            handshake.responder().to_bytes(),
            self.protocol().as_bytes(),
        )
    }
}

pub fn initiator_binding(protocol: &Alpn, local_peer: PeerID) -> ProofBinding {
    ProofBinding::initiator(
        protocol.as_bytes().to_vec(),
        Some(local_peer.to_bytes()),
        None,
    )
}

pub fn initiator_link_binding(protocol: &Alpn, shared_link: [u8; 16]) -> ProofBinding {
    ProofBinding::initiator(protocol.as_bytes().to_vec(), None, Some(shared_link))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IngressContext, IngressInterfaceId};
    use identity::{IdentityProvider, InMemoryProvider};

    fn peer(seed: u8) -> PeerID {
        PeerID::from_public_key(InMemoryProvider::from_seed([seed; 32]).master_public_key())
    }

    fn accepted(peer: Option<PeerID>, ingress: IngressContext) -> AcceptedSession<()> {
        AcceptedSession::new((), Alpn::new("mere/murm/v1"), peer, ingress)
    }

    #[test]
    fn iroh_facts_carry_the_authenticated_initiator() {
        let facts = accepted(Some(peer(4)), IngressContext::iroh()).session_facts();
        assert_eq!(facts.transport, CarrierKind::Iroh);
        assert_eq!(facts.authenticated_initiator, Some(peer(4).to_bytes()));
        assert_eq!(facts.ingress.shared_link, None);
        assert_eq!(facts.protocol, b"mere/murm/v1".to_vec());
    }

    #[test]
    fn memory_facts_carry_its_constructed_counterparty() {
        let facts = accepted(Some(peer(9)), IngressContext::memory()).session_facts();
        assert_eq!(facts.transport, CarrierKind::Memory);
        assert_eq!(facts.authenticated_initiator, Some(peer(9).to_bytes()));
    }

    #[test]
    fn reticulum_facts_keep_the_honest_none_and_the_bearer_detail() {
        let facts = accepted(
            None,
            IngressContext::reticulum(IngressInterfaceId(7), [0xab; 16]),
        )
        .session_facts();
        assert_eq!(facts.transport, CarrierKind::Reticulum);
        assert_eq!(
            facts.authenticated_initiator, None,
            "best-effort acceptance must not invent an initiator"
        );
        assert_eq!(facts.ingress.local_interface, Some(7));
        assert_eq!(facts.ingress.shared_link, Some([0xab; 16]));
    }

    #[test]
    fn the_local_interface_is_carried_but_never_signed() {
        let here = accepted(
            None,
            IngressContext::reticulum(IngressInterfaceId(1), [0xcd; 16]),
        )
        .session_facts();
        let there = accepted(
            None,
            IngressContext::reticulum(IngressInterfaceId(9_999), [0xcd; 16]),
        )
        .session_facts();

        assert_ne!(here.ingress.local_interface, there.ingress.local_interface);
        assert_eq!(
            here.proof_binding(),
            there.proof_binding(),
            "a purely local number cannot change what a peer has to sign"
        );
    }

    #[test]
    fn the_two_roles_derive_the_same_binding() {
        let alpn = Alpn::new("mere/murm/v1");
        let initiator = peer(4);
        let responder = accepted(Some(initiator), IngressContext::iroh())
            .session_facts()
            .proof_binding();
        assert_eq!(responder, initiator_binding(&alpn, initiator));
    }

    #[test]
    fn a_link_binding_pins_the_link_and_names_no_peer() {
        let alpn = Alpn::new("mere/murm/v1");
        let responder = accepted(
            None,
            IngressContext::reticulum(IngressInterfaceId(3), [0x11; 16]),
        )
        .session_facts()
        .proof_binding();
        assert_eq!(responder, initiator_link_binding(&alpn, [0x11; 16]));
        assert_ne!(
            responder,
            initiator_link_binding(&alpn, [0x22; 16]),
            "a different link is a different binding"
        );
    }

    #[test]
    fn webrtc_facts_keep_the_honest_none_and_the_bearer_detail() {
        let facts = accepted(None, IngressContext::webrtc([0x11; 16])).session_facts();
        assert_eq!(facts.transport, CarrierKind::Other);
        assert_eq!(
            facts.authenticated_initiator, None,
            "the WebRTC carrier authenticates no initiator"
        );
        assert_eq!(facts.ingress.local_interface, None);
        assert_eq!(facts.ingress.shared_link, Some([0x11; 16]));
    }

    #[test]
    fn in_process_facts_are_a_local_doors_facts() {
        let facts = accepted(None, IngressContext::in_process([0x33; 16])).session_facts();
        assert_eq!(facts.transport, CarrierKind::Other);
        assert_eq!(facts.authenticated_initiator, None);
        assert_eq!(facts.ingress.local_interface, None);
        assert_eq!(facts.ingress.shared_link, Some([0x33; 16]));
    }

    #[test]
    fn a_webrtc_binding_pins_the_link_and_names_no_peer() {
        let alpn = Alpn::new("mere/murm/v1");
        let responder = accepted(None, IngressContext::webrtc([0x11; 16]))
            .session_facts()
            .proof_binding();
        assert_eq!(responder, initiator_link_binding(&alpn, [0x11; 16]));
        assert_ne!(
            responder,
            initiator_link_binding(&alpn, [0x22; 16]),
            "a different link is a different binding"
        );
    }

    #[test]
    fn into_session_hands_back_the_stream_and_the_same_facts() {
        let session = accepted(Some(peer(4)), IngressContext::iroh());
        let expected = session.session_facts();
        let ((), facts) = session.into_session();
        assert_eq!(facts, expected);
    }

    #[tokio::test]
    async fn outbound_memory_metadata_matches_the_independent_acceptance_binding() {
        use crate::{Transport, memory::MemoryTransport};
        let (left, right) = MemoryTransport::pair(peer(4), peer(9));
        let alpn = Alpn::new("mere/outbound-test/v1");
        let outbound = left.connect_session(peer(9), alpn.clone()).await.unwrap();
        let accepted = right.accept(alpn).await.unwrap();
        assert_eq!(outbound.authenticated_initiator, Some(peer(4)));
        assert_eq!(
            outbound.proof_binding(),
            accepted.session_facts().proof_binding()
        );
    }
}

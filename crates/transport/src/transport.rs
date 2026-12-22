use std::future::Future;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::{AcceptedSession, Alpn, OutboundSession, PeerID, TransportError};

pub trait Transport: Send + Sync {
    type Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static;

    fn local_peer_id(&self) -> PeerID;

    fn carrier_context(&self) -> crate::IngressContext {
        crate::IngressContext::bare(crate::TransportKind::Unreported)
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        let _ = peer;
        None
    }

    fn connect(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> impl Future<Output = Result<Self::Stream, TransportError>> + Send;

    fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> impl Future<Output = Result<OutboundSession<Self::Stream>, TransportError>> + Send {
        async move {
            let stream = self.connect(peer, alpn.clone()).await?;
            Ok(OutboundSession::new(
                stream,
                alpn,
                None,
                None,
                crate::IngressContext::bare(crate::TransportKind::Unreported),
            ))
        }
    }

    fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> impl Future<Output = Result<bool, TransportError>> + Send {
        let _ = (peer, carrier, endpoint);
        async { Ok(false) }
    }

    fn accept(
        &self,
        alpn: Alpn,
    ) -> impl Future<Output = Result<AcceptedSession<Self::Stream>, TransportError>> + Send;
}

impl<T: Transport> Transport for Arc<T> {
    type Stream = T::Stream;

    fn local_peer_id(&self) -> PeerID {
        T::local_peer_id(self)
    }

    fn carrier_context(&self) -> crate::IngressContext {
        T::carrier_context(self)
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        T::holds_route(self, peer)
    }

    fn connect(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> impl Future<Output = Result<Self::Stream, TransportError>> + Send {
        T::connect(self, peer, alpn)
    }

    fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> impl Future<Output = Result<OutboundSession<Self::Stream>, TransportError>> + Send {
        T::connect_session(self, peer, alpn)
    }

    fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> impl Future<Output = Result<bool, TransportError>> + Send {
        T::learn_address(self, peer, carrier, endpoint)
    }

    fn accept(
        &self,
        alpn: Alpn,
    ) -> impl Future<Output = Result<AcceptedSession<Self::Stream>, TransportError>> + Send {
        T::accept(self, alpn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryTransport;
    use identity::{IdentityProvider, InMemoryProvider};
    use tokio::io::DuplexStream;

    struct UnknownOutbound(MemoryTransport);

    impl Transport for UnknownOutbound {
        type Stream = DuplexStream;

        fn local_peer_id(&self) -> PeerID {
            self.0.local_peer_id()
        }

        async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<Self::Stream, TransportError> {
            self.0.connect(peer, alpn).await
        }

        async fn accept(
            &self,
            alpn: Alpn,
        ) -> Result<AcceptedSession<Self::Stream>, TransportError> {
            self.0.accept(alpn).await
        }
    }

    #[tokio::test]
    async fn default_outbound_facts_do_not_guess_from_a_local_routing_identity() {
        let local =
            PeerID::from_public_key(InMemoryProvider::from_seed([91; 32]).master_public_key());
        let remote =
            PeerID::from_public_key(InMemoryProvider::from_seed([92; 32]).master_public_key());
        let (left, right) = MemoryTransport::pair(local, remote);
        let alpn = Alpn::new("mere/outbound-test/v1");
        let outbound = UnknownOutbound(left)
            .connect_session(remote, alpn.clone())
            .await
            .unwrap();
        assert_eq!(outbound.authenticated_initiator, None);
        assert_eq!(outbound.shared_link, None);
        assert_eq!(
            outbound.context,
            crate::IngressContext::bare(crate::TransportKind::Unreported)
        );
        assert_eq!(outbound.protocol, alpn);
        assert_eq!(right.accept(alpn).await.unwrap().peer, Some(local));
    }
}

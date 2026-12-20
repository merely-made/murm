use crate::{Alpn, IngressContext, PeerID};

#[derive(Debug)]
pub struct OutboundSession<S> {
    pub stream: S,
    pub protocol: Alpn,
    pub authenticated_initiator: Option<PeerID>,
    pub shared_link: Option<[u8; 16]>,
    pub context: IngressContext,
}

impl<S> OutboundSession<S> {
    pub fn new(
        stream: S,
        protocol: Alpn,
        authenticated_initiator: Option<PeerID>,
        shared_link: Option<[u8; 16]>,
        context: IngressContext,
    ) -> Self {
        Self {
            stream,
            protocol,
            authenticated_initiator,
            shared_link,
            context,
        }
    }

    pub fn into_stream(self) -> S {
        self.stream
    }
}

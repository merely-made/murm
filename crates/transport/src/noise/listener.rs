use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::mux::{Mux, MuxStream, Queues, Turns, queues};
use crate::security::{SetupLimits, SetupStats};
use crate::{AcceptedSession, Alpn, IngressContext, PeerID, TransportError};

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("noise: {context}: {error}"))
}

pub struct NoiseListener {
    local: PeerID,
    local_addr: SocketAddr,
    queues: Queues,
    mux: Arc<Mux>,
    turns: Turns<SocketAddr>,
    answered: StdMutex<HashMap<SocketAddr, PeerID>>,
    acceptor: JoinHandle<()>,
}

impl NoiseListener {
    pub async fn bind(
        identity: Ed25519Keypair,
        addr: SocketAddr,
        alpns: Vec<Alpn>,
    ) -> Result<Self, TransportError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| backend("bind", e))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| backend("local addr", e))?;
        let identity = Arc::new(identity);
        let (inbound, queues) = queues(alpns, IngressContext::noise());
        let mux = Mux::new(identity, inbound, None, SetupLimits::default());
        let acceptor = tokio::spawn(accept_loop(listener, Arc::downgrade(&mux)));
        Ok(Self {
            local: mux.local_peer_id(),
            local_addr,
            queues,
            mux,
            turns: Turns::new(),
            answered: StdMutex::new(HashMap::new()),
            acceptor,
        })
    }

    #[must_use]
    pub fn with_setup(self, max_pending: usize, limits: SetupLimits) -> Self {
        self.mux.set_setup(max_pending, limits);
        self
    }

    pub fn local_peer_id(&self) -> PeerID {
        self.local
    }

    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        Ok(self.local_addr)
    }

    pub fn accept_setup_stats(&self) -> SetupStats {
        self.mux.accept_stats()
    }

    pub fn dial_setup_stats(&self) -> SetupStats {
        self.mux.dial_stats()
    }

    pub async fn connect_addr(
        &self,
        addr: SocketAddr,
        alpn: &Alpn,
    ) -> Result<(MuxStream, PeerID), TransportError> {
        if let Some(stream) = self.reuse(addr, alpn).await? {
            return Ok(stream);
        }
        let _turn = self.turns.take(addr).await;
        if let Some(stream) = self.reuse(addr, alpn).await? {
            return Ok(stream);
        }
        let tcp = async move {
            TcpStream::connect(addr)
                .await
                .map_err(|e| backend("tcp connect", e))
        };
        let handle = self.mux.dial(tcp, None).await?;
        let peer = handle.peer();
        self.answered
            .lock()
            .expect("the address map is never poisoned")
            .insert(addr, peer);
        Ok((self.mux.stream(&handle, alpn).await?, peer))
    }

    async fn reuse(
        &self,
        addr: SocketAddr,
        alpn: &Alpn,
    ) -> Result<Option<(MuxStream, PeerID)>, TransportError> {
        let known = self
            .answered
            .lock()
            .expect("the address map is never poisoned")
            .get(&addr)
            .copied();
        let Some(peer) = known else {
            return Ok(None);
        };
        Ok(self
            .mux
            .reuse(peer, alpn)
            .await?
            .map(|stream| (stream, peer)))
    }

    #[cfg(test)]
    pub(crate) fn mux(&self) -> &Mux {
        &self.mux
    }

    pub async fn accept_alpn(
        &self,
        alpn: &Alpn,
    ) -> Result<AcceptedSession<MuxStream>, TransportError> {
        self.queues.accept(alpn).await
    }
}

impl Drop for NoiseListener {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

async fn accept_loop(listener: TcpListener, mux: Weak<Mux>) {
    loop {
        match listener.accept().await {
            Ok((tcp, _from)) => {
                if !Mux::admit(&mux, tcp) {
                    return;
                }
            },
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

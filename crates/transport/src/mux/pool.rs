use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::connection::{Driver, Handle, Settings};
use super::stream::Shared;
use super::{
    IDLE_TIMEOUT, Inbound, MAX_PENDING_CONNECTIONS, MAX_PROTOCOL_BYTES, MUX_PROTOCOL, MuxStream,
    Refusal, backend, settings,
};
use crate::noise::{NoiseHandshakeFacts, write_len_prefixed};
use crate::security::{
    PreparedStream, ServiceSecurityPolicy, SessionSecurityFacts, SetupError, SetupGate,
    SetupLimits, SetupStats,
};
use crate::{Alpn, PeerID, RateClass, TransportError};

struct Setup {
    accept: SetupGate,
    dial: SetupGate,
    limits: SetupLimits,
    idle: Duration,
}

pub(crate) struct Mux {
    identity: Arc<Ed25519Keypair>,
    local: PeerID,
    rate: Option<RateClass>,
    inbound: Arc<Inbound>,
    setup: StdMutex<Setup>,
    live: StdMutex<HashMap<PeerID, Handle>>,
    drivers: StdMutex<HashMap<u64, AbortHandle>>,
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn refused(error: SetupError) -> TransportError {
    match error {
        SetupError::PeerOrProtocolMismatch => backend(
            "handshake",
            "the dialled peer answered as another peer, or not with yamux",
        ),
        other => backend("setup", other),
    }
}

impl Mux {
    pub(crate) fn new(
        identity: Arc<Ed25519Keypair>,
        inbound: Inbound,
        rate: Option<RateClass>,
        limits: SetupLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            local: PeerID::from_public_key(identity.public_key()),
            identity,
            rate,
            inbound: Arc::new(inbound),
            setup: StdMutex::new(Setup {
                accept: SetupGate::new(MAX_PENDING_CONNECTIONS),
                dial: SetupGate::new(MAX_PENDING_CONNECTIONS),
                limits,
                idle: IDLE_TIMEOUT,
            }),
            live: StdMutex::new(HashMap::new()),
            drivers: StdMutex::new(HashMap::new()),
        })
    }

    pub(crate) fn local_peer_id(&self) -> PeerID {
        self.local
    }

    pub(crate) fn set_setup(&self, max_pending: usize, limits: SetupLimits) {
        let mut setup = lock(&self.setup);
        setup.accept = SetupGate::new(max_pending);
        setup.dial = SetupGate::new(max_pending);
        setup.limits = limits;
    }

    #[cfg(test)]
    pub(crate) fn set_idle(&self, idle: Duration) {
        lock(&self.setup).idle = idle;
    }

    pub(crate) fn accept_stats(&self) -> SetupStats {
        lock(&self.setup).accept.stats()
    }

    pub(crate) fn dial_stats(&self) -> SetupStats {
        lock(&self.setup).dial.stats()
    }

    fn policy(&self, accept: bool, expected: Option<PeerID>) -> (SetupGate, ServiceSecurityPolicy) {
        let setup = lock(&self.setup);
        let gate = if accept { &setup.accept } else { &setup.dial };
        (
            gate.clone(),
            ServiceSecurityPolicy::noise(Alpn::new(MUX_PROTOCOL), expected, setup.limits.clone()),
        )
    }

    pub(crate) async fn reuse(
        &self,
        peer: PeerID,
        alpn: &Alpn,
    ) -> Result<Option<MuxStream>, TransportError> {
        if alpn.len() > MAX_PROTOCOL_BYTES {
            return Err(backend("connect", "the protocol name is over 512 bytes"));
        }
        let Some(handle) = lock(&self.live).get(&peer).cloned() else {
            return Ok(None);
        };
        match open(&handle, alpn).await {
            Ok(stream) => Ok(Some(stream)),
            Err(Refusal::Full) => Err(full()),
            Err(Refusal::Closed) => {
                self.forget(&handle.shared);
                Ok(None)
            },
        }
    }

    pub(crate) async fn stream(
        &self,
        handle: &Handle,
        alpn: &Alpn,
    ) -> Result<MuxStream, TransportError> {
        open(handle, alpn).await.map_err(|refusal| match refusal {
            Refusal::Full => full(),
            Refusal::Closed => backend("connect", "the connection ended as the stream opened"),
        })
    }

    pub(crate) async fn dial<S, F>(
        self: &Arc<Self>,
        establish: F,
        expected: Option<PeerID>,
    ) -> Result<Handle, TransportError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
        F: Future<Output = Result<S, TransportError>>,
    {
        let (gate, policy) = self.policy(false, expected);
        let guard = gate.reserve(&policy).map_err(refused)?;
        let carrier = guard.run(establish).await.map_err(refused)??;
        let (secured, facts, guard) = guard
            .noise_initiator(&self.identity, carrier)
            .await
            .map_err(refused)?;
        let SessionSecurityFacts::Noise(facts) = facts else {
            guard.refused();
            return Err(backend("setup", "the gate reported another profile"));
        };
        guard.admitted().map_err(refused)?;
        let handle = self.start(secured, facts.handshake().clone(), yamux::Mode::Client);
        Ok(self.offer(handle))
    }

    pub(crate) fn admit<S>(owner: &Weak<Self>, carrier: S) -> bool
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let Some(this) = owner.upgrade() else {
            return false;
        };
        let (gate, policy) = this.policy(true, None);
        let guard = match gate.reserve(&policy) {
            Ok(guard) => guard,
            Err(error) => {
                tracing::debug!(%error, "inbound stream refused before Noise setup");
                return true;
            },
        };
        let identity = Arc::clone(&this.identity);
        let owner = Weak::clone(owner);
        drop(this);
        tokio::spawn(async move {
            let started = Instant::now();
            let (secured, facts, guard) = match guard.noise_responder(&identity, carrier).await {
                Ok(ready) => ready,
                Err(error) => {
                    tracing::debug!(%error, after = ?started.elapsed(), "inbound Noise setup failed");
                    return;
                },
            };
            tracing::debug!(after = ?started.elapsed(), "inbound Noise setup finished");
            let SessionSecurityFacts::Noise(facts) = facts else {
                guard.refused();
                return;
            };
            if guard.admitted().is_err() {
                return;
            }
            if let Some(this) = owner.upgrade() {
                let handle = this.start(secured, facts.handshake().clone(), yamux::Mode::Server);
                this.offer(handle);
            }
        });
        true
    }

    fn start<S>(
        self: &Arc<Self>,
        secured: PreparedStream<S>,
        facts: NoiseHandshakeFacts,
        mode: yamux::Mode,
    ) -> Handle
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let (idle, deadline) = {
            let setup = lock(&self.setup);
            (setup.idle, setup.limits.timeout)
        };
        let (config, cap) = settings(self.rate);
        let shared = Arc::new(Shared::new(facts));
        let (driver, handle) = Driver::new(
            secured,
            Arc::clone(&shared),
            Arc::clone(&self.inbound),
            Settings {
                mode,
                config,
                cap,
                idle: match mode {
                    yamux::Mode::Client => idle,
                    yamux::Mode::Server => idle * 2,
                },
                deadline,
            },
        );
        let owner = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            driver.run().await;
            if let Some(owner) = owner.upgrade() {
                owner.forget(&shared);
                lock(&owner.drivers).remove(&shared.id);
            }
        });
        let mut drivers = lock(&self.drivers);
        if !handle.shared.is_closed() {
            drivers.insert(handle.shared.id, task.abort_handle());
        }
        handle
    }

    fn offer(&self, handle: Handle) -> Handle {
        let peer = handle.peer();
        let mut live = lock(&self.live);
        if let Some(current) = live.get(&peer)
            && !current.shared.is_closed()
            && !self.prefers(&handle.shared, &current.shared)
        {
            return current.clone();
        }
        live.insert(peer, handle.clone());
        handle
    }

    fn prefers(&self, new: &Shared, current: &Shared) -> bool {
        let peer = new.facts.peer();
        let smaller = if self.local.to_bytes() < peer.to_bytes() {
            self.local
        } else {
            peer
        };
        new.facts.initiator() == smaller && current.facts.initiator() != smaller
    }

    fn forget(&self, shared: &Shared) {
        let mut live = lock(&self.live);
        let peer = shared.facts.peer();
        if live
            .get(&peer)
            .is_some_and(|handle| handle.shared.id == shared.id)
        {
            live.remove(&peer);
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        for (_, task) in lock(&self.drivers).drain() {
            task.abort();
        }
    }
}

fn full() -> TransportError {
    backend(
        "connect",
        "the connection holds as many streams as it takes",
    )
}

async fn open(handle: &Handle, alpn: &Alpn) -> Result<MuxStream, Refusal> {
    let mut counted = handle.open().await?;
    write_len_prefixed(&mut counted.stream, alpn.as_bytes())
        .await
        .map_err(|_| Refusal::Closed)?;
    Ok(MuxStream::new(counted, alpn.clone()))
}

pub(crate) struct Turns<K>(StdMutex<HashMap<K, Arc<Mutex<()>>>>);

impl<K: Eq + Hash> Turns<K> {
    pub(crate) fn new() -> Self {
        Self(StdMutex::new(HashMap::new()))
    }

    pub(crate) async fn take(&self, key: K) -> OwnedMutexGuard<()> {
        let turn = Arc::clone(lock(&self.0).entry(key).or_default());
        turn.lock_owned().await
    }
}

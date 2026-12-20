use identity::IdentityProvider;
use insigne::delegation::SignedDelegationCertificate;
use notochord::{
    AdmittedSecureSession, DenyReason, IoHandshakeError, LocalNetworkPolicy, NetworkId, ProfileRef,
    RequestedAction, RevocationLedger, SecureChannelFacts, SecureIdentityPolicy, SessionHello,
    SessionReply, TrafficClass, admit_session_secure, initiate_session,
};
use std::time::Duration;
use transport::security::{
    PreparedStream, ServiceSecurityPolicy, SetupError, SetupGate, SetupLimits, SetupStats,
};
use transport::{
    Alpn, BoundedAcceptHandle, BoundedAcceptStats, IrohStream, IrohTransport, PeerID, Transport,
    TransportError,
};

pub const GEMOT_ALPN: &[u8] = b"mere/gemot-coop/ocapn-suite-31f0b806/v1";
pub const GEMOT_DOMAIN: &str = "mere.gemot";
pub const GEMOT_SERVICE: &str = "/services/gemot-coop";
pub const CONNECT: &str = "connect";

pub type NativeAdmitted = AdmittedSecureSession<PreparedStream<IrohStream>>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Carrier(#[from] TransportError),
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    HandshakeIo(#[from] IoHandshakeError),
    #[error(transparent)]
    Hello(#[from] notochord::HandshakeError),
    #[error("OCapN service admission refused: {0:?}")]
    Refused(DenyReason),
    #[error("OCapN service action mismatch")]
    ActionMismatch,
    #[error("OCapN responder refused admission")]
    RemoteRefused,
}

pub struct Credentials<'a, I: IdentityProvider> {
    pub identity: &'a I,
    pub network: NetworkId,
    pub profile: ProfileRef,
    pub nonce: [u8; 32],
    pub delegations: Vec<SignedDelegationCertificate>,
}

pub struct Connected {
    pub stream: PreparedStream<IrohStream>,
    pub secure_channel: SecureChannelFacts,
    pub reply: SessionReply,
}

#[derive(Clone, Debug)]
pub struct NativeService {
    protocol: Alpn,
    action: RequestedAction,
    gate: SetupGate,
    limits: SetupLimits,
}

pub struct NativeListener<'a> {
    service: NativeService,
    carrier: &'a IrohTransport,
    ingress: BoundedAcceptHandle,
}

impl NativeListener<'_> {
    pub fn ingress_stats(&self) -> BoundedAcceptStats {
        self.ingress.stats()
    }

    pub async fn accept(
        &self,
        policy: &LocalNetworkPolicy,
        ledger: &RevocationLedger,
        clock: impl Fn() -> u64,
        active_sessions: u32,
    ) -> Result<NativeAdmitted, Error> {
        self.service
            .accept_bound(self.carrier, policy, ledger, clock, active_sessions)
            .await
    }
}

impl NativeService {
    pub fn new(
        protocol: Alpn,
        action: RequestedAction,
        max_pending: usize,
        limits: SetupLimits,
    ) -> Self {
        Self {
            protocol,
            action,
            gate: SetupGate::new(max_pending),
            limits,
        }
    }

    pub fn gemot(max_pending: usize, limits: SetupLimits) -> Self {
        Self::new(
            Alpn::from_bytes(GEMOT_ALPN),
            RequestedAction {
                domain: GEMOT_DOMAIN.into(),
                path: GEMOT_SERVICE.into(),
                action: CONNECT.into(),
            },
            max_pending,
            limits,
        )
    }

    pub fn protocol(&self) -> &Alpn {
        &self.protocol
    }
    pub fn stats(&self) -> SetupStats {
        self.gate.stats()
    }

    pub async fn register<'a>(
        &self,
        carrier: &'a IrohTransport,
        capacity: usize,
        first_stream_timeout: Duration,
    ) -> Result<NativeListener<'a>, Error> {
        let ingress = carrier.register_bounded_alpn(
            self.protocol.clone(),
            capacity,
            first_stream_timeout.min(self.limits.timeout),
        )?;
        Ok(NativeListener {
            service: self.clone(),
            carrier,
            ingress,
        })
    }

    async fn accept_bound(
        &self,
        carrier: &IrohTransport,
        policy: &LocalNetworkPolicy,
        ledger: &RevocationLedger,
        clock: impl Fn() -> u64,
        active_sessions: u32,
    ) -> Result<NativeAdmitted, Error> {
        let (accepted, arrived_at) = carrier.accept_observed(self.protocol.clone()).await?;
        let (stream, facts) = accepted.into_session();
        let mut limits = self.limits.clone();
        limits.timeout = limits
            .timeout
            .checked_sub(arrived_at.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(SetupError::Deadline {
                stage: transport::security::SetupStage::Establishment,
            })?;
        let security = ServiceSecurityPolicy::native(self.protocol.clone(), None, limits);
        let (stream, evidence, guard) = self.gate.reserve(&security)?.native(stream)?;
        let channel = evidence
            .secure_channel_facts()
            .ok_or(SetupError::Security)?;
        let session = match guard
            .run(admit_session_secure(
                stream,
                policy,
                ledger,
                &facts,
                &channel,
                SecureIdentityPolicy::BoundChannelApplicationProof,
                clock(),
                active_sessions,
            ))
            .await??
        {
            Ok(session) => session,
            Err(reason) => {
                guard.refused();
                return Err(Error::Refused(reason));
            },
        };
        if session.session.principal.action != self.action {
            guard.refused();
            return Err(Error::ActionMismatch);
        }
        guard.admitted()?;
        Ok(session)
    }

    pub async fn connect<I: IdentityProvider>(
        &self,
        carrier: &IrohTransport,
        expected_server: PeerID,
        credentials: Credentials<'_, I>,
    ) -> Result<Connected, Error> {
        let security = ServiceSecurityPolicy::native(
            self.protocol.clone(),
            Some(expected_server),
            self.limits.clone(),
        );
        let guard = self.gate.reserve(&security)?;
        let outbound = guard
            .run(carrier.connect_session(expected_server, self.protocol.clone()))
            .await??;
        let binding = outbound.proof_binding();
        let (mut stream, evidence, guard) = guard.native(outbound.stream)?;
        let channel = evidence
            .secure_channel_facts()
            .ok_or(SetupError::Security)?;
        let hello = SessionHello::issue_secure(
            credentials.identity,
            credentials.network,
            credentials.profile,
            self.action.clone(),
            TrafficClass::Interactive,
            credentials.nonce,
            &binding.with_secure_channel(channel.clone()),
            credentials.delegations,
        )?;
        let reply = guard
            .run(initiate_session(&mut stream, &hello, &Default::default()))
            .await??;
        if !reply.is_accept() {
            guard.refused();
            return Err(Error::RemoteRefused);
        }
        guard.admitted()?;
        Ok(Connected {
            stream,
            secure_channel: channel,
            reply,
        })
    }
}

use std::net::{IpAddr, SocketAddr};
use std::time::Instant;

use str0m::change::SdpOffer;
use str0m::crypto::Fingerprint;
use str0m::{Candidate, Rtc, RtcConfig};
use tokio::net::UdpSocket;

use crate::error::FingerprintError;
use crate::fingerprint::{
    DTLS_FINGERPRINT_BYTES, DtlsFingerprint, FINGERPRINT_ALGORITHM, FingerprintRole,
};
use crate::native::error::NativeError;
use crate::native::session::{Carrier, CarrierConfig, serve_advertised};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswererConfig {
    pub bind: SocketAddr,
    pub advertise: Vec<IpAddr>,
    pub carrier: CarrierConfig,
}

impl Default for AnswererConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], 0)),
            advertise: Vec::new(),
            carrier: CarrierConfig::default(),
        }
    }
}

pub fn fingerprint_from_str0m(
    role: FingerprintRole,
    fingerprint: &Fingerprint,
) -> Result<DtlsFingerprint, FingerprintError> {
    if !fingerprint
        .hash_func
        .eq_ignore_ascii_case(FINGERPRINT_ALGORITHM)
    {
        return Err(FingerprintError::Algorithm {
            got: fingerprint.hash_func.clone(),
        });
    }
    let digest: [u8; DTLS_FINGERPRINT_BYTES] =
        fingerprint
            .bytes
            .as_slice()
            .try_into()
            .map_err(|_| FingerprintError::OctetCount {
                got: fingerprint.bytes.len(),
            })?;
    Ok(DtlsFingerprint::new(role, digest))
}

pub struct Answerer {
    rtc: Rtc,
    socket: UdpSocket,
    local_addr: SocketAddr,
    candidate_addr: SocketAddr,
    carrier: CarrierConfig,
    answered: bool,
}

impl Answerer {
    pub async fn bind(config: AnswererConfig) -> Result<Self, NativeError> {
        let socket = UdpSocket::bind(config.bind)
            .await
            .map_err(|source| NativeError::Bind {
                addr: config.bind,
                source,
            })?;
        let local_addr = socket.local_addr().map_err(NativeError::Socket)?;

        let mut rtc = RtcConfig::new().clear_codecs().build(Instant::now());

        let mut addresses: Vec<SocketAddr> = Vec::new();
        if !local_addr.ip().is_unspecified() {
            addresses.push(local_addr);
        }
        for ip in &config.advertise {
            addresses.push(SocketAddr::new(*ip, local_addr.port()));
        }
        if addresses.is_empty() {
            return Err(NativeError::NoCandidate(format!(
                "bound to the unspecified address {local_addr}: supply `advertise` addresses, \
                 this crate does no interface discovery"
            )));
        }

        let mut candidate_addr: Option<SocketAddr> = None;
        for address in &addresses {
            let candidate = Candidate::host(*address, "udp")
                .map_err(|err| NativeError::NoCandidate(err.to_string()))?;
            if rtc.add_local_candidate(candidate).is_some() {
                candidate_addr.get_or_insert(*address);
            }
        }
        let Some(candidate_addr) = candidate_addr else {
            return Err(NativeError::NoCandidate(format!(
                "the peer connection accepted none of {addresses:?}"
            )));
        };

        Ok(Self {
            rtc,
            socket,
            local_addr,
            candidate_addr,
            carrier: config.carrier,
            answered: false,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn candidate_addr(&self) -> SocketAddr {
        self.candidate_addr
    }

    pub fn carrier_config(&self) -> &CarrierConfig {
        &self.carrier
    }

    pub fn local_fingerprint(&mut self) -> Result<DtlsFingerprint, NativeError> {
        let fingerprint = self.rtc.direct_api().local_dtls_fingerprint().clone();
        Ok(fingerprint_from_str0m(
            FingerprintRole::Server,
            &fingerprint,
        )?)
    }

    pub fn answer(&mut self, offer: &str) -> Result<String, NativeError> {
        let offer = SdpOffer::from_sdp_string(offer)
            .map_err(|err| NativeError::Signaling(err.to_string()))?;
        let answer = self
            .rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|err| NativeError::Signaling(err.to_string()))?;
        self.answered = true;
        Ok(answer.to_sdp_string())
    }

    pub async fn accept(self) -> Result<Carrier, NativeError> {
        if !self.answered {
            return Err(NativeError::Signaling(
                "no offer has been answered yet".to_owned(),
            ));
        }
        serve_advertised(self.rtc, self.socket, self.carrier, self.candidate_addr).await
    }
}

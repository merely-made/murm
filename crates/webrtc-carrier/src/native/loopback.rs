use std::net::SocketAddr;
use std::time::Instant;

use tokio::net::UdpSocket;

use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::{ChannelConfig, Reliability};
use str0m::{Candidate, Rtc, RtcConfig};

use crate::FingerprintRole;
use crate::native::answerer::{Answerer, AnswererConfig};
use crate::native::session::{Carrier, CarrierConfig, serve};

pub struct LoopbackOfferer {
    pub rtc: Rtc,
    pub socket: UdpSocket,
    pending: Option<SdpPendingOffer>,
    pub offer: String,
}

impl LoopbackOfferer {
    pub async fn create(label: &str) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("a loopback UDP port");
        let addr: SocketAddr = socket.local_addr().expect("a local address");

        let mut rtc = RtcConfig::new().clear_codecs().build(Instant::now());
        let candidate = Candidate::host(addr, "udp").expect("a host candidate");
        assert!(
            rtc.add_local_candidate(candidate).is_some(),
            "the loopback host candidate must be accepted, or nothing downstream tests anything"
        );

        let mut change = rtc.sdp_api();
        let _channel = change.add_channel_with_config(ChannelConfig {
            label: label.to_owned(),
            ordered: true,
            reliability: Reliability::Reliable,
            ..ChannelConfig::default()
        });
        let (offer, pending) = change.apply().expect("a data channel requires negotiation");
        let offer = offer.to_sdp_string();

        Self {
            rtc,
            socket,
            pending: Some(pending),
            offer,
        }
    }

    pub fn accept_answer(&mut self, answer: &str) {
        let answer = SdpAnswer::from_sdp_string(answer).expect("the answer parses");
        let pending = self.pending.take().expect("one answer per offer");
        self.rtc
            .sdp_api()
            .accept_answer(pending, answer)
            .expect("the answer applies");
    }
}

pub async fn loopback_pair(config: CarrierConfig) -> (Carrier, Carrier) {
    let mut offerer = LoopbackOfferer::create(&config.channel_label).await;

    let mut answerer = Answerer::bind(AnswererConfig {
        bind: "127.0.0.1:0".parse().expect("a literal address"),
        advertise: Vec::new(),
        carrier: config.clone(),
    })
    .await
    .expect("the answerer binds");

    let declared = answerer
        .local_fingerprint()
        .expect("the host's own fingerprint is sha-256");
    assert_eq!(declared.role().name(), "server");

    let answer = answerer.answer(&offerer.offer).expect("an SDP answer");
    offerer.accept_answer(&answer);

    let peer_config = CarrierConfig {
        local_dtls_role: FingerprintRole::Client,
        ..config.clone()
    };
    let (answered, offered) = tokio::join!(
        answerer.accept(),
        serve(offerer.rtc, offerer.socket, peer_config)
    );

    let answered = answered.expect("the answerer's channel opens");
    let offered = offered.expect("the offerer's channel opens");

    let host = answered
        .fingerprints()
        .expect("the host observed the handshake");
    let peer = offered
        .fingerprints()
        .expect("the peer observed the handshake");
    assert_eq!(host, peer, "the two ends disagree about the DTLS handshake");
    assert_eq!(
        host.server().digest(),
        declared.digest(),
        "the host's negotiated certificate is the one it published"
    );
    assert_ne!(
        host.client().canonical_bytes(),
        host.server().canonical_bytes(),
        "two distinct certificates must produce two distinct canonical forms"
    );

    (answered, offered)
}

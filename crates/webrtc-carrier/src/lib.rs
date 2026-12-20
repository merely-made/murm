#![cfg_attr(doctest, doc = include_str!("../tests/doctests.md"))]
#![doc(html_root_url = "https://docs.rs/webrtc-carrier/0.0.1")]
#![warn(missing_docs)]
#![warn(unsafe_code)]

mod backpressure;
mod challenge;
mod codec;
mod error;
mod fingerprint;
mod frame;
mod invite;

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
mod browser;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod native;

pub use crate::backpressure::{
    Backpressure, DEFAULT_HIGH_WATER_BYTES, DEFAULT_LOW_WATER_BYTES, MAX_QUEUED_BYTES,
};
#[cfg(all(feature = "browser", target_arch = "wasm32"))]
pub use crate::browser::{
    BrowserError, BrowserInitiator, BrowserInitiatorConfig, BufferedAmountSource, FrameAssembler,
    IceCandidate, IceServer, IceTransportPolicy, SendGate,
};
pub use crate::challenge::{
    LINK_CHALLENGE_VERSION, LinkChallenge, MAX_TRANSCRIPT_FIELD_BYTES, NONCE_BYTES,
    SHARED_LINK_BYTES, SHARED_LINK_DOMAIN,
};
pub use crate::error::{
    BackpressureError, ChallengeError, FingerprintError, FrameError, InviteError, InviteIdError,
};
pub use crate::fingerprint::{
    CANONICAL_FINGERPRINT_BYTES, DTLS_FINGERPRINT_BYTES, DtlsFingerprint, FINGERPRINT_ALGORITHM,
    FingerprintRole,
};
pub use crate::frame::{
    FRAME_HEADER_BYTES, FrameHeader, MAX_FRAME_BYTES, MAX_FRAME_PAYLOAD_BYTES, decode_frame,
    encode_frame, encode_frame_into,
};
pub use crate::invite::{
    HOST_CHALLENGE_SIGNATURE_DOMAIN, INVITE_DESCRIPTOR_DOMAIN, INVITE_FRAGMENT_PREFIX,
    INVITE_ID_BYTES, INVITE_V1_VERSION, InviteId, InviteV1, MAX_INVITE_BYTES,
    REDEMPTION_PROOF_DOMAIN, challenge_signature_bytes, redemption_signing_bytes,
};

pub use crate::invite::ReleaseRefV1;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const STAGE: &str = "pre-alpha";

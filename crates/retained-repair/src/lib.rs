#![forbid(unsafe_code)]

mod collector;
mod producer;
mod profile;
pub mod wire;

pub use collector::{Collector, CollectorStats, ReceiveOutcome, RecoveredObject};
pub use producer::{Decision, PreparedFrame, Producer, ProducerStats, PublishOutcome, Settlement};
pub use profile::{Oti, Profile};
pub use wire::Lane;

pub const MAX_OBJECTS: usize = 4;
pub const MAX_OBJECT_OCTETS: usize = 16 * 1024;
pub const MAX_RETAINED_ORIGINAL_OCTETS: usize = 64 * 1024;
pub const MAX_FRAME_OCTETS: usize = 512;
pub const MAX_SYMBOLS_PER_OBJECT: usize = 512;
pub const MAX_EPOCH_DECODE_WORK: u64 = 4096;
pub const MAX_EPOCH_TICK: u32 = 8192;
pub const MAX_ESI: u32 = 4095;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameToken(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectMetadata {
    pub generation: u64,
    pub digest: [u8; 32],
    pub object_octets: u32,
    pub publish_at: u32,
    pub expires_at: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpiryReport {
    pub objects: Vec<ObjectMetadata>,
    pub invalidated_token: Option<FrameToken>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidProfile(&'static str),
    WrongAuthority,
    ClockRegression,
    EpochExhausted,
    AdvanceRequired,
    InvalidExpiry,
    ObjectSize,
    Full { next_expiry: Option<u32> },
    GenerationReused,
    ConflictingObject,
    UnknownGeneration,
    PendingFrame,
    StaleToken,
    TokenExhausted,
    EsiExhausted,
    MalformedFrame,
    InvalidSignature,
    ProfileMismatch,
    ExpiredFrame,
    DecodeBudget,
    ReconstructedDigestMismatch,
    CodecInvariant,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "retained repair: {self:?}")
    }
}
impl std::error::Error for Error {}

pub(crate) fn check_clock(last: Option<u32>, now: u32) -> Result<(), Error> {
    if now > MAX_EPOCH_TICK {
        return Err(Error::EpochExhausted);
    }
    if last.is_some_and(|last| now < last) {
        return Err(Error::ClockRegression);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

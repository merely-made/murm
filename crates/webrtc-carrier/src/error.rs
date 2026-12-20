use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("frame declares {declared} payload bytes, over the {max}-byte maximum")]
    Oversize {
        declared: u64,
        max: usize,
    },
    #[error("frame header incomplete: {available} of {needed} prefix bytes")]
    ShortHeader {
        needed: usize,
        available: usize,
    },
    #[error("frame incomplete: {available} of {needed} bytes")]
    Incomplete {
        needed: usize,
        available: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InviteIdError {
    #[error("invite id must be {expected} hex-encoded bytes, got {got} characters")]
    Length {
        expected: usize,
        got: usize,
    },
    #[error("invite id contains a non-hex character")]
    NotHex,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FingerprintError {
    #[error("fingerprint algorithm must be sha-256, got `{got}`")]
    Algorithm {
        got: String,
    },
    #[error("fingerprint attribute is not `<algorithm> <hex>`")]
    Attribute,
    #[error("fingerprint must be 32 octets, got {got}")]
    OctetCount {
        got: usize,
    },
    #[error("fingerprint octet {index} is not two uppercase hex digits")]
    Octet {
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChallengeError {
    #[error("expected the {expected} fingerprint in this slot, got the {got} one")]
    RoleMismatch {
        expected: &'static str,
        got: &'static str,
    },
    #[error("transcript field `{field}` is {len} bytes, over the {max}-byte maximum")]
    FieldTooLong {
        field: &'static str,
        len: usize,
        max: usize,
    },
    #[error("transcript field `{field}` is empty")]
    FieldEmpty {
        field: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InviteError {
    #[error("invite is {got} bytes, over the {max}-byte maximum")]
    Oversize {
        got: usize,
        max: usize,
    },
    #[error("text is not a well-formed invite fragment")]
    BadFragment,
    #[error("invite version {got} is not supported")]
    BadVersion {
        got: u16,
    },
    #[error("invite field `{field}` is empty")]
    FieldEmpty {
        field: &'static str,
    },
    #[error("invite field `{field}` is {got} bytes, over the {max}-byte maximum")]
    FieldTooLong {
        field: &'static str,
        got: usize,
        max: usize,
    },
    #[error("invite bytes are malformed")]
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackpressureError {
    #[error("high-water mark {requested} exceeds the {max}-byte ceiling")]
    HighWaterTooLarge {
        requested: usize,
        max: usize,
    },
    #[error("high-water mark must be above zero")]
    HighWaterZero,
    #[error("low-water mark {low} must be strictly below high-water {high}")]
    MarksNotSeparated {
        high: usize,
        low: usize,
    },
}

mod admission;
mod budget;
mod channel;
#[cfg(feature = "i2p")]
pub mod i2p;
mod leg;
mod pump;
mod session;

pub use admission::{Admission, Credentials};
pub use budget::{DeviceBudget, DeviceLimits, DeviceStats, FlowLimits};
pub use leg::{RelayLeg, RelayLegs};
pub use session::{RelayChannel, RelayGrant, RelayRequest, RelayService, RelayTarget};

pub const RELAY_PROTOCOL: &[u8] = b"murm/relay/stream/v1";
pub const RECIPIENT_PROTOCOL: &[u8] = b"murm/relay/recipient/v1";

#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    #[error("invalid relay limits")]
    InvalidLimits,
    #[error("relay capacity exhausted")]
    Capacity,
    #[error("relay authority unavailable or expired")]
    Unauthorized,
    #[error("relay session setup failed")]
    Setup,
    #[error("relay legs would link a hidden leg to an address")]
    HiddenToAddress,
    #[error("relay secure setup failed: {0}")]
    SecureSetup(transport::security::SetupError),
    #[error("relay stream failed")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests;

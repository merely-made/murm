mod carrier;
mod discovery;
mod handle;
#[cfg(test)]
mod tests;
pub(crate) mod user_data;

pub use iroh::{EndpointAddr, RelayUrl};

pub use carrier::{
    Carrier, CarrierError, ConnectionDirection, ConnectionReport, RegistrationId, Signer,
};
pub use handle::{
    CarrierHandle, CarrierHandleBuilder, DEFAULT_OBSERVED_ADDRESS_CAPACITY,
    DEFAULT_OBSERVED_ADDRESS_TTL, EndpointError,
};

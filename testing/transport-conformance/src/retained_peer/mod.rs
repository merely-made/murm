mod actor;
mod format;
mod protocol;
mod provenance;
mod stdio;

pub use protocol::{MAX_LINE_BYTES, MAX_REQUESTS, MAX_TOTAL_BYTES, SCHEMA};
pub use stdio::{IDLE_TIMEOUT, LIFETIME, REQUEST_TIMEOUT, run_stdio};

#[cfg(test)]
mod tests;

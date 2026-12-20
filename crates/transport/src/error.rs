use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("ALPN not registered")]
    AlpnNotRegistered,

    #[error("connection refused by peer")]
    ConnectionRefused,

    #[error("transport closed")]
    Closed,

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("backend error: {0}")]
    Backend(String),
}

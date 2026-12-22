use crate::hidden_transport::{HiddenSession, HiddenTransport};
use crate::i2p::{I2pAddress, I2pError, I2pSession, I2pStream};

pub type I2pTransport = HiddenTransport<I2pSession>;

impl HiddenSession for I2pSession {
    type Address = I2pAddress;
    type Stream = I2pStream;
    type Error = I2pError;

    const CARRIER: &'static str = "i2p";
    const TICKET_PREFIX: &'static str = "mi2p1.";

    fn publishes(&self) -> bool {
        self.profile().publishes()
    }

    fn is_alive(&self) -> bool {
        I2pSession::is_alive(self)
    }

    fn local_address(&self) -> Result<String, I2pError> {
        Ok(self.address()?.as_str().to_owned())
    }

    fn parse_address(text: &str) -> Option<I2pAddress> {
        I2pAddress::parse(text).ok()
    }

    async fn dial(&self, address: &I2pAddress) -> Result<I2pStream, I2pError> {
        self.connect(address).await
    }

    async fn answer(&self) -> Result<I2pStream, I2pError> {
        self.accept().await
    }
}

#[cfg(all(test, feature = "test-identity"))]
#[path = "i2p_transport_tests.rs"]
mod tests;

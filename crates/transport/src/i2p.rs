use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
mod anonymous;
pub use anonymous::anonymous_i2p_key;
pub use truchman::{Bridge, Key};
use truchman::{SessionOptions, StreamSession};

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct I2pAddress(String);
impl I2pAddress {
    pub fn parse(value: &str) -> Result<Self, I2pError> {
        let name = value.strip_suffix(".b32.i2p").ok_or(I2pError::Profile)?;
        if name.len() != 52
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        {
            return Err(I2pError::Profile);
        }
        if !matches!(name.as_bytes()[51], b'a' | b'q') {
            return Err(I2pError::Profile);
        }
        Ok(Self(value.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for I2pAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("I2pAddress { private }")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TunnelProfile {
    inbound: u8,
    outbound: u8,
    quantity: u8,
    publish: bool,
}
impl TunnelProfile {
    pub fn new(inbound: u8, outbound: u8, quantity: u8, publish: bool) -> Result<Self, I2pError> {
        if !(1..=8).contains(&inbound)
            || !(1..=8).contains(&outbound)
            || !(1..=16).contains(&quantity)
        {
            return Err(I2pError::Profile);
        }
        Ok(Self {
            inbound,
            outbound,
            quantity,
            publish,
        })
    }
    pub fn options(self) -> SessionOptions {
        SessionOptions {
            options: vec![
                ("inbound.length".into(), self.inbound.to_string()),
                ("outbound.length".into(), self.outbound.to_string()),
                ("inbound.lengthVariance".into(), "0".into()),
                ("outbound.lengthVariance".into(), "0".into()),
                ("inbound.quantity".into(), self.quantity.to_string()),
                ("outbound.quantity".into(), self.quantity.to_string()),
                (
                    "i2cp.dontPublishLeaseSet".into(),
                    (!self.publish).to_string(),
                ),
                ("i2cp.leaseSetEncType".into(), "4".into()),
            ],
            ..SessionOptions::default()
        }
    }
    pub fn publishes(self) -> bool {
        self.publish
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum I2pError {
    #[error("I2P profile or locator refused")]
    Profile,
    #[error("I2P provider unavailable")]
    Unavailable,
}

#[derive(Clone)]
pub struct I2pSession {
    session: Arc<StreamSession>,
    profile: TunnelProfile,
}
impl std::fmt::Debug for I2pSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("I2pSession")
            .field("profile", &self.profile)
            .field("alive", &self.is_alive())
            .finish_non_exhaustive()
    }
}
impl I2pSession {
    pub async fn create(
        bridge: Bridge,
        key: Key,
        profile: TunnelProfile,
        timeout: Duration,
    ) -> Result<Self, I2pError> {
        if !bridge.addr().ip().is_loopback()
            || timeout.is_zero()
            || timeout > Duration::from_secs(300)
        {
            return Err(I2pError::Profile);
        }
        let session = tokio::time::timeout(
            timeout,
            StreamSession::create(bridge, key, profile.options()),
        )
        .await
        .map_err(|_| I2pError::Unavailable)?
        .map_err(|_| I2pError::Unavailable)?;
        Ok(Self {
            session: Arc::new(session),
            profile,
        })
    }
    pub fn address(&self) -> Result<I2pAddress, I2pError> {
        if !self.profile.publish || !self.is_alive() {
            return Err(I2pError::Unavailable);
        }
        I2pAddress::parse(&self.session.destination().b32())
    }
    pub fn profile(&self) -> TunnelProfile {
        self.profile
    }
    pub fn is_alive(&self) -> bool {
        self.session.is_alive()
    }
    pub async fn closed(&self) {
        self.session.closed().await
    }
    pub async fn connect(&self, address: &I2pAddress) -> Result<I2pStream, I2pError> {
        let work = async {
            let destination = self
                .session
                .lookup(address.as_str())
                .await
                .map_err(|_| I2pError::Unavailable)?;
            if destination.b32() != address.as_str() {
                return Err(I2pError::Unavailable);
            }
            let stream = self
                .session
                .connect(&destination)
                .await
                .map_err(|_| I2pError::Unavailable)?;
            Ok(self.wrap(stream))
        };
        tokio::select! { result = work => result, _ = self.closed() => Err(I2pError::Unavailable) }
    }
    pub async fn accept(&self) -> Result<I2pStream, I2pError> {
        if !self.profile.publish {
            return Err(I2pError::Profile);
        }
        tokio::select! {
            result = self.session.accept() => result.map(|(stream, _)| self.wrap(stream)).map_err(|error| {
                tracing::debug!(cause = %cause(&error), "SAM accept failed");
                I2pError::Unavailable
            }),
            _ = self.closed() => Err(I2pError::Unavailable),
        }
    }
    fn wrap(&self, stream: truchman::Stream) -> I2pStream {
        let session = self.session.clone();
        I2pStream {
            stream,
            closed: Box::pin(async move { session.closed().await }),
            ended: false,
        }
    }
}

/// A SAM failure without the bridge's own text, which can name a destination.
fn cause(error: &truchman::Error) -> String {
    match error {
        truchman::Error::Io(error) => format!("i/o: {:?}", error.kind()),
        truchman::Error::Protocol(_) => "unexpected reply".into(),
        truchman::Error::Refused { .. } => "refused".into(),
        truchman::Error::LineTooLong => "reply line too long".into(),
        _ => "other".into(),
    }
}

pub struct I2pStream {
    stream: truchman::Stream,
    closed: Pin<Box<dyn Future<Output = ()> + Send>>,
    ended: bool,
}
impl I2pStream {
    fn available(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if !self.ended {
            self.ended = self.closed.as_mut().poll(cx).is_ready();
        }
        if self.ended {
            Err(io::ErrorKind::NotConnected.into())
        } else {
            Ok(())
        }
    }
}
impl AsyncRead for I2pStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Err(error) = self.available(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}
impl AsyncWrite for I2pStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Err(error) = self.available(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Err(error) = self.available(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;

#[cfg(feature = "test-identity")]
#[doc(hidden)]
pub mod fixture;

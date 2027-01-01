use std::path::PathBuf;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use arti_client::config::TorClientConfigBuilder;
use arti_client::{BootstrapBehavior, DataStream, StreamPrefs, TorClient};
use futures::{Stream, StreamExt};
use safelog::DisplayRedacted;
use tokio::sync::Mutex;
use tor_cell::relaycell::msg::Connected;
use tor_hscrypto::pk::HsId;
use tor_hsservice::config::OnionServiceConfigBuilder;
use tor_hsservice::{HsNickname, RunningOnionService, StreamRequest, handle_rend_requests};
use tor_proto::stream::IncomingStreamRequest;
use tor_rtcompat::PreferredRuntime;
use transport::hidden_transport::{HiddenSession, HiddenTransport};

pub const ONION_PORT: u16 = 7370;
pub const WEB_PORT: u16 = 80;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
const BOOTSTRAP_RETRY: Duration = Duration::from_secs(15);

pub type TorTransport = HiddenTransport<TorSession>;

#[derive(Debug, thiserror::Error)]
pub enum TorError {
    #[error("Tor settings refused: {0}")]
    Config(String),
    #[error("Tor is unavailable: {0}")]
    Client(#[from] arti_client::Error),
    #[error("this session offers no onion service")]
    Closed,
}

#[derive(Clone)]
pub struct EmbeddedTor {
    client: Arc<TorClient<PreferredRuntime>>,
}

impl EmbeddedTor {
    pub fn open(state: impl Into<PathBuf>) -> Result<Self, TorError> {
        let state = state.into();
        let config =
            TorClientConfigBuilder::from_directories(state.join("state"), state.join("cache"))
                .build()
                .map_err(|error| TorError::Config(error.to_string()))?;
        let runtime =
            PreferredRuntime::current().map_err(|error| TorError::Config(error.to_string()))?;
        let client = TorClient::with_runtime(runtime)
            .config(config)
            .bootstrap_behavior(BootstrapBehavior::OnDemand)
            .create_unbootstrapped()?;
        Ok(Self { client })
    }

    pub async fn bootstrap(&self) -> Result<(), TorError> {
        Ok(self.client.bootstrap().await?)
    }

    pub fn ready(&self) -> bool {
        self.client.bootstrap_status().ready_for_traffic()
    }

    pub fn dialer(&self) -> TorSession {
        TorSession {
            client: self.client.isolated_client(),
            service: None,
        }
    }

    pub fn service(&self, name: &str) -> Result<TorSession, TorError> {
        Ok(TorSession {
            client: self.client.isolated_client(),
            service: Some(Arc::new(self.launch(name, ONION_PORT)?)),
        })
    }

    pub async fn connect(&self, onion: &str, port: u16) -> Result<DataStream, TorError> {
        let address = TorSession::parse_address(onion)
            .ok_or_else(|| TorError::Config("not an onion address".into()))?;
        dial(&self.client.isolated_client(), &address.0, port).await
    }

    pub fn web(&self, name: &str) -> Result<WebOnion, TorError> {
        self.launch(name, WEB_PORT).map(WebOnion)
    }

    fn launch(&self, name: &str, port: u16) -> Result<Service, TorError> {
        let refused = |error: &dyn std::fmt::Display| TorError::Config(error.to_string());
        let nickname = HsNickname::new(name.to_owned()).map_err(|error| refused(&error))?;
        let config = OnionServiceConfigBuilder::default()
            .nickname(nickname)
            .build()
            .map_err(|error| refused(&error))?;
        let (running, requests) = self
            .client
            .launch_onion_service(config)?
            .ok_or(TorError::Closed)?;
        let client = self.client.clone();
        let connecting = tokio::spawn(async move {
            while client.bootstrap().await.is_err() {
                tokio::time::sleep(BOOTSTRAP_RETRY).await;
            }
        });
        Ok(Service {
            port,
            running,
            connecting,
            requests: Mutex::new(Box::pin(handle_rend_requests(requests))),
        })
    }
}

async fn dial(
    client: &TorClient<PreferredRuntime>,
    onion: &str,
    port: u16,
) -> Result<DataStream, TorError> {
    let mut prefs = StreamPrefs::new();
    prefs.connect_to_onion_services(arti_client::config::BoolOrAuto::Explicit(true));
    Ok(client.connect_with_prefs((onion, port), &prefs).await?)
}

struct Service {
    port: u16,
    running: Arc<RunningOnionService>,
    connecting: tokio::task::JoinHandle<()>,
    requests: Mutex<Pin<Box<dyn Stream<Item = StreamRequest> + Send>>>,
}

impl Service {
    fn address(&self) -> Result<String, TorError> {
        let id = self.running.onion_address().ok_or(TorError::Closed)?;
        Ok(onion(&id))
    }

    fn reachable(&self) -> bool {
        self.running.status().state().is_fully_reachable()
    }

    async fn answer(&self) -> Result<DataStream, TorError> {
        let mut requests = self.requests.lock().await;
        while let Some(request) = requests.next().await {
            let ours = matches!(
                request.request(),
                IncomingStreamRequest::Begin(begin) if begin.port().get() == self.port
            );
            if !ours {
                let _ = request.shutdown_circuit();
                continue;
            }
            let accepted = request.accept(Connected::new_empty());
            if let Ok(Ok(stream)) = tokio::time::timeout(ANSWER_TIMEOUT, accepted).await {
                return Ok(stream);
            }
        }
        Err(TorError::Closed)
    }
}

pub struct WebOnion(Service);

impl WebOnion {
    pub fn address(&self) -> Result<String, TorError> {
        self.0.address()
    }

    pub fn reachable(&self) -> bool {
        self.0.reachable()
    }

    pub async fn accept(&self) -> Result<DataStream, TorError> {
        self.0.answer().await
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.connecting.abort();
    }
}

#[derive(Clone)]
pub struct TorSession {
    client: Arc<TorClient<PreferredRuntime>>,
    service: Option<Arc<Service>>,
}

impl TorSession {
    pub fn reachable(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.reachable())
    }
}

#[derive(Clone)]
pub struct OnionAddress(String);

impl std::fmt::Debug for OnionAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnionAddress { private }")
    }
}

fn onion(id: &HsId) -> String {
    id.display_unredacted().to_string()
}

impl HiddenSession for TorSession {
    type Address = OnionAddress;
    type Stream = DataStream;
    type Error = TorError;

    const CARRIER: &'static str = "tor";
    const TICKET_PREFIX: &'static str = "mtor1.";

    fn publishes(&self) -> bool {
        self.service.is_some()
    }

    fn is_alive(&self) -> bool {
        true
    }

    /// `answer` fails only once the onion service has ended.
    fn answers_again(&self) -> bool {
        false
    }

    fn local_address(&self) -> Result<String, TorError> {
        self.service.as_ref().ok_or(TorError::Closed)?.address()
    }

    fn parse_address(text: &str) -> Option<OnionAddress> {
        let id = HsId::from_str(text).ok()?;
        (onion(&id) == text).then(|| OnionAddress(text.to_owned()))
    }

    async fn dial(&self, address: &OnionAddress) -> Result<DataStream, TorError> {
        dial(&self.client, &address.0, ONION_PORT).await
    }

    async fn answer(&self) -> Result<DataStream, TorError> {
        let service = self.service.as_ref().ok_or(TorError::Closed)?;
        service.answer().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONION: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";

    #[test]
    fn only_whole_canonical_onion_names_are_accepted() {
        assert!(TorSession::parse_address(ONION).is_some());
        for bad in [
            ONION.to_uppercase(),
            format!("www.{ONION}"),
            ONION.replace("duck", "suck"),
            ONION.trim_end_matches(".onion").into(),
            "example.com".into(),
            String::new(),
        ] {
            assert!(TorSession::parse_address(&bad).is_none(), "{bad}");
        }
    }
}

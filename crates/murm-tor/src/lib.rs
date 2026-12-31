use std::path::PathBuf;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use arti_client::config::TorClientConfigBuilder;
use arti_client::{BootstrapBehavior, DataStream, StreamPrefs, TorClient, TorClientConfig};
use futures::{Stream, StreamExt};
use safelog::DisplayRedacted;
use tokio::sync::{Mutex, Notify};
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
    state: PathBuf,
    config: TorClientConfig,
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
            .config(config.clone())
            .bootstrap_behavior(BootstrapBehavior::OnDemand)
            .create_unbootstrapped()?;
        Ok(Self {
            state,
            config,
            client,
        })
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

    pub fn remove_service(&self, name: &str) -> Result<(), TorError> {
        let refused = |error: &dyn std::fmt::Display| TorError::Config(error.to_string());
        let nickname = HsNickname::new(name.to_owned()).map_err(|error| refused(&error))?;
        let nick = nickname.to_string();
        let state_dir = self.state.join("state");
        for dir in [
            state_dir.join("keystore").join("hss").join(&nick),
            state_dir.join("hss").join(&nick),
        ] {
            let mut attempt = 0u8;
            loop {
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                    Err(error)
                        if attempt < 25
                            && error.kind() == std::io::ErrorKind::PermissionDenied =>
                    {
                        attempt += 1;
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(error) => {
                        return Err(TorError::Config(format!(
                            "could not remove {}: {error}",
                            dir.display()
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn launch(&self, name: &str, port: u16) -> Result<Service, TorError> {
        let refused = |error: &dyn std::fmt::Display| TorError::Config(error.to_string());
        let nickname = HsNickname::new(name.to_owned()).map_err(|error| refused(&error))?;
        let svc_config = OnionServiceConfigBuilder::default()
            .nickname(nickname.clone())
            .build()
            .map_err(|error| refused(&error))?;
        let hsid = TorClient::<PreferredRuntime>::create_onion_service(&self.config, svc_config)?
            .generate_identity_key(Default::default())
            .map_err(|error| refused(&error))?;
        let address = onion(&hsid);
        let shared = Arc::new(ServiceShared {
            stopped: AtomicBool::new(false),
            live: StdMutex::new(None),
            ready: Notify::new(),
        });
        let client = self.client.clone();
        let task_shared = Arc::clone(&shared);
        let connecting = tokio::spawn(async move {
            while client.bootstrap().await.is_err() {
                if task_shared.stopped.load(Ordering::Acquire) {
                    return;
                }
                tokio::time::sleep(BOOTSTRAP_RETRY).await;
            }
            if task_shared.stopped.load(Ordering::Acquire) {
                return;
            }
            let mut attempt = 0u8;
            let (running, requests) = loop {
                let Ok(cfg) = OnionServiceConfigBuilder::default()
                    .nickname(nickname.clone())
                    .build()
                else {
                    return;
                };
                match client.launch_onion_service(cfg) {
                    Ok(Some(pair)) => break pair,
                    Ok(None) => return,
                    Err(error)
                        if attempt < 25 && format!("{error:?}").contains("AlreadyLocked") =>
                    {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                    Err(_) => {
                        if task_shared.stopped.load(Ordering::Acquire) {
                            return;
                        }
                        tokio::time::sleep(BOOTSTRAP_RETRY).await;
                    }
                }
            };
            let live = Arc::new(LiveService {
                running,
                requests: Mutex::new(Box::pin(handle_rend_requests(requests))),
            });
            if task_shared.stopped.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = task_shared.live.lock()
                && !task_shared.stopped.load(Ordering::Acquire)
            {
                *guard = Some(live);
            }
            task_shared.ready.notify_waiters();
        });
        Ok(Service {
            port,
            address,
            shared,
            connecting,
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

struct LiveService {
    running: Arc<RunningOnionService>,
    requests: Mutex<Pin<Box<dyn Stream<Item = StreamRequest> + Send>>>,
}

struct ServiceShared {
    stopped: AtomicBool,
    live: StdMutex<Option<Arc<LiveService>>>,
    ready: Notify,
}

struct Service {
    port: u16,
    address: String,
    shared: Arc<ServiceShared>,
    connecting: tokio::task::JoinHandle<()>,
}

impl Service {
    fn address(&self) -> Result<String, TorError> {
        Ok(self.address.clone())
    }

    fn live(&self) -> Option<Arc<LiveService>> {
        self.shared.live.lock().ok()?.clone()
    }

    fn reachable(&self) -> bool {
        self.live()
            .is_some_and(|live| live.running.status().state().is_fully_reachable())
    }

    async fn answer(&self) -> Result<DataStream, TorError> {
        let live = loop {
            let notified = self.shared.ready.notified();
            if let Some(live) = self.live() {
                break live;
            }
            if self.shared.stopped.load(Ordering::Acquire) {
                return Err(TorError::Closed);
            }
            notified.await;
        };
        let mut requests = live.requests.lock().await;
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
        self.shared.stopped.store(true, Ordering::Release);
        self.connecting.abort();
        if let Ok(mut guard) = self.shared.live.lock() {
            *guard = None;
        }
        self.shared.ready.notify_waiters();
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_service_deletes_the_onion_key_and_state() {
        let temp = tempfile::tempdir().unwrap();
        let tor = EmbeddedTor::open(temp.path()).unwrap();
        let web = tor.web("page-one").unwrap();
        let first = web.address().unwrap();
        assert!(TorSession::parse_address(&first).is_some());
        drop(web);
        tokio::task::yield_now().await;

        let same = tor.web("page-one").unwrap();
        assert_eq!(same.address().unwrap(), first);
        drop(same);
        tokio::task::yield_now().await;

        tor.remove_service("page-one").unwrap();
        assert!(!temp.path().join("state/keystore/hss/page-one").exists());
        assert!(!temp.path().join("state/hss/page-one").exists());

        let fresh = tor.web("page-one").unwrap();
        assert_ne!(fresh.address().unwrap(), first);
    }
}

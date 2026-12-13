// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`IrohTransportBuilder`] and the bind: the endpoint p2panda-net 0.12.2
//! built, made here.

use std::net::{SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use std::time::Duration;

use iroh::address_lookup::AddressLookupBuilder;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{BindOpts, EndpointHooks, PortmapperConfig, QuicTransportConfig, presets};

use super::IrohTransport;
use super::network::{DEFAULT_NETWORK_ID, NetworkId, salted_alpn};
use super::outcome::Outcomes;
use super::protocols::{self, Protocols};
use crate::blob_source::SharedBlobSource;
use crate::blobs::{BlobPeerAuthorizer, BlobReadAuthorizer, BlobScope, BlobStore};
use crate::iroh_carrier::blob_protocols::{BlobHandler, BlobServing};
use crate::iroh_carrier::bounded_accept::AcceptQueues;
use crate::iroh_carrier::open_connections::OpenConnections;
use crate::iroh_carrier::{BindIps, HeldSeed};
use crate::{Alpn, PeerID, TransportError};

/// Idle time before a keep-alive, p2panda-net's: lower than both peers' idle
/// timeout.
pub const DEFAULT_KEEP_ALIVE: Duration = Duration::from_secs(5);
/// Inactivity before a connection times out, p2panda-net's.
pub const DEFAULT_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Outcome records buffered for a subscriber that falls behind.
pub const DEFAULT_OUTCOME_CAPACITY: usize = 256;
/// Stack zeroed after a bind when [`IrohTransportBuilder::wipe_after_bind`]
/// is on: above the deepest seed copy measured below the bind (48 KiB).
pub const DEFAULT_BIND_WIPE: usize = 128 * 1024;
/// Whether QUIC sends go through the kernel's segmentation offload unless
/// set. Off on Windows: iroh #4708 reports replies on an accepted connection
/// lost there when the two peers also hold a connection the other way.
/// `tests/both_ways.rs` measures it (murm_under_p2mere D23).
pub const DEFAULT_SEGMENTATION_OFFLOAD: bool = !cfg!(windows);

/// One deferred change to iroh's endpoint builder: a hook or an address
/// lookup the caller supplied.
type EndpointStep = Box<dyn FnOnce(iroh::endpoint::Builder) -> iroh::endpoint::Builder + Send>;

/// Builder for [`IrohTransport`]. Start one with the scoped-identity
/// constructors on [`IrohTransport`].
pub struct IrohTransportBuilder<'a> {
    pub(super) signing_seed: HeldSeed,
    alpns: Vec<Alpn>,
    blobs: BlobServing<'a>,
    relay_urls: Vec<iroh::RelayUrl>,
    pub(super) bind: BindIps,
    lan_ip: Option<std::net::IpAddr>,
    extra_lookup: bool,
    pub(super) bind_port: Option<u16>,
    pub(super) network_id: NetworkId,
    keep_alive: Duration,
    max_idle_timeout: Duration,
    outcome_capacity: usize,
    steps: Vec<EndpointStep>,
    bind_thread: bool,
    bind_wipe: usize,
    segmentation_offload: bool,
}

impl<'a> IrohTransportBuilder<'a> {
    pub(super) fn new(signing_seed: HeldSeed) -> Self {
        Self {
            signing_seed,
            alpns: Vec::new(),
            blobs: BlobServing::None,
            relay_urls: Vec::new(),
            bind: BindIps::WILDCARD,
            lan_ip: None,
            extra_lookup: false,
            bind_port: None,
            network_id: DEFAULT_NETWORK_ID,
            keep_alive: DEFAULT_KEEP_ALIVE,
            max_idle_timeout: DEFAULT_MAX_IDLE_TIMEOUT,
            outcome_capacity: DEFAULT_OUTCOME_CAPACITY,
            steps: Vec::new(),
            bind_thread: false,
            bind_wipe: 0,
            segmentation_offload: DEFAULT_SEGMENTATION_OFFLOAD,
        }
    }

    /// Mere-defined ALPNs to register, salted; each gets its own accept queue.
    pub fn alpns(mut self, alpns: Vec<Alpn>) -> Self {
        self.alpns = alpns;
        self
    }

    /// Serve the iroh-blobs protocol against the given store.
    pub fn blobs<'b>(self, store: &'b BlobStore) -> IrohTransportBuilder<'b> {
        self.serving(BlobServing::Plain(store))
    }

    /// Serve blobs only to peers admitted by the domain-owned authorizer.
    pub fn authorized_blobs<'b>(
        self,
        store: &'b BlobStore,
        authorizer: BlobPeerAuthorizer,
    ) -> IrohTransportBuilder<'b> {
        self.serving(BlobServing::Authorized(store, authorizer))
    }

    /// Serve only hashes retained by `scope` to that scope's current readers.
    pub fn scoped_blobs<'b>(
        self,
        store: &'b BlobStore,
        scope: BlobScope,
        authorizer: BlobReadAuthorizer,
    ) -> IrohTransportBuilder<'b> {
        self.serving(BlobServing::Scoped(store, scope, authorizer))
    }

    /// Serve `scope` from a [`BlobSource`](crate::blob_source::BlobSource)
    /// instead of a store held here.
    pub fn scoped_source<'b>(
        self,
        source: SharedBlobSource,
        scope: BlobScope,
    ) -> IrohTransportBuilder<'b> {
        self.serving(BlobServing::Source(source, scope))
    }

    fn serving<'b>(self, blobs: BlobServing<'b>) -> IrohTransportBuilder<'b> {
        IrohTransportBuilder {
            signing_seed: self.signing_seed,
            alpns: self.alpns,
            blobs,
            relay_urls: self.relay_urls,
            bind: self.bind,
            lan_ip: self.lan_ip,
            extra_lookup: self.extra_lookup,
            bind_port: self.bind_port,
            network_id: self.network_id,
            keep_alive: self.keep_alive,
            max_idle_timeout: self.max_idle_timeout,
            outcome_capacity: self.outcome_capacity,
            steps: self.steps,
            bind_thread: self.bind_thread,
            bind_wipe: self.bind_wipe,
            segmentation_offload: self.segmentation_offload,
        }
    }

    /// Register an iroh relay. None by default: without one a peer is
    /// reachable only at a directly routable address the other side knows.
    pub fn relay_url(mut self, url: iroh::RelayUrl) -> Self {
        self.relay_urls.push(url);
        self
    }

    /// Restrict this endpoint to one assigned private IP and its interface
    /// prefix. Disables router port mapping and relays. Additional lookups
    /// or relay URLs fail the bind. Takes precedence over `bind_ips`, even
    /// when a host policy reapplies its ordinary bind defaults afterwards.
    pub fn lan_only(mut self, ip: std::net::IpAddr) -> Self {
        self.lan_ip = Some(ip);
        self
    }

    /// The addresses the endpoint binds; [`BindIps::WILDCARD`] unless set.
    pub fn bind_ips(mut self, bind: BindIps) -> Self {
        self.bind = bind;
        self
    }

    /// A fixed UDP port for both the IPv4 and the IPv6 socket, so the
    /// listen address survives a restart. `None` (the default) and `Some(0)`
    /// let the system choose. A port already in use fails the bind with a
    /// [`TransportError::Backend`] naming it; there is no fallback. A host
    /// with no IPv6 binds the IPv4 socket alone ([`BindIps::v6_available`]).
    pub fn bind_port(mut self, port: Option<u16>) -> Self {
        self.bind_port = port;
        self
    }

    /// Bind `127.0.0.1` and `::1` only, as single-host tests and fixtures do
    /// (long-runs D1).
    pub fn loopback(self) -> Self {
        self.bind_ips(BindIps::LOOPBACK)
    }

    /// The network id Mere ALPNs are salted with; [`DEFAULT_NETWORK_ID`]
    /// unless set. Peers on different ids cannot negotiate them.
    pub fn network_id(mut self, network_id: NetworkId) -> Self {
        self.network_id = network_id;
        self
    }

    /// Idle time before a keep-alive; [`DEFAULT_KEEP_ALIVE`] unless set.
    pub fn keep_alive(mut self, interval: Duration) -> Self {
        self.keep_alive = interval;
        self
    }

    /// Inactivity before a connection times out;
    /// [`DEFAULT_MAX_IDLE_TIMEOUT`] unless set.
    pub fn max_idle_timeout(mut self, timeout: Duration) -> Self {
        self.max_idle_timeout = timeout;
        self
    }

    /// Outcome records buffered per subscriber;
    /// [`DEFAULT_OUTCOME_CAPACITY`] unless set.
    pub fn outcome_capacity(mut self, capacity: usize) -> Self {
        self.outcome_capacity = capacity;
        self
    }

    /// Install an iroh endpoint hook, after the transport's own
    /// open-connection hook.
    pub fn hooks(mut self, hooks: impl EndpointHooks + 'static) -> Self {
        self.steps
            .push(Box::new(move |builder| builder.hooks(hooks)));
        self
    }

    /// Add an address lookup consulted after the transport's own store.
    pub fn address_lookup(mut self, lookup: impl AddressLookupBuilder) -> Self {
        self.extra_lookup = true;
        self.steps
            .push(Box::new(move |builder| builder.address_lookup(lookup)));
        self
    }

    /// Poll iroh's endpoint bind on a thread of its own that exits after,
    /// so the key copies it leaves on its stack go with that stack. iroh's
    /// own tasks still run on the caller's runtime. Off unless set.
    pub fn bind_on_own_thread(mut self, on: bool) -> Self {
        self.bind_thread = on;
        self
    }

    /// Zero this many bytes of stack below the bind once it returns, on the
    /// thread that resumes it; 0 (the default) does not wipe. See
    /// [`DEFAULT_BIND_WIPE`].
    pub fn wipe_after_bind(mut self, bytes: usize) -> Self {
        self.bind_wipe = bytes;
        self
    }

    /// Send QUIC batches through the kernel's segmentation offload;
    /// [`DEFAULT_SEGMENTATION_OFFLOAD`] unless set. Applies to accepted
    /// connections and to dials that bring no QUIC settings of their own.
    pub fn segmentation_offload(mut self, on: bool) -> Self {
        self.segmentation_offload = on;
        self
    }

    /// Bind the endpoint. Consumes the builder.
    pub async fn bind(self) -> Result<IrohTransport, TransportError> {
        bind(self).await
    }
}

fn bind_error(e: iroh::endpoint::BindError, port: Option<u16>) -> TransportError {
    match port.filter(|p| *p != 0) {
        Some(port) => TransportError::Backend(format!(
            "bind port {port} unavailable (already in use?): endpoint: {e}"
        )),
        None => TransportError::Backend(format!("endpoint: {e}")),
    }
}

/// Zero about `bytes` of stack below the caller, a page at a time.
#[inline(never)]
fn wipe_stack(bytes: usize) {
    const PAGE: usize = 4096;
    #[inline(never)]
    fn page(left: usize) {
        let mut buf = [0u8; PAGE];
        for b in &mut buf {
            // SAFETY: `b` is a valid, aligned byte of a local array.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::hint::black_box(&mut buf);
        if left > PAGE {
            page(left - PAGE);
        }
    }
    if bytes > 0 {
        page(bytes);
    }
}

fn quic_config(
    keep_alive: Duration,
    idle: Duration,
    segmentation_offload: bool,
) -> Result<QuicTransportConfig, TransportError> {
    let idle = idle
        .try_into()
        .map_err(|e| TransportError::Backend(format!("max idle timeout: {e}")))?;
    Ok(QuicTransportConfig::builder()
        .keep_alive_interval(keep_alive)
        .max_idle_timeout(Some(idle))
        .enable_segmentation_offload(segmentation_offload)
        .build())
}

/// The portmapper setting for `bind`: a loopback endpoint has no gateway to
/// map, and UPnP's search would bind a socket on every interface.
pub(super) fn portmapper(bind: BindIps) -> PortmapperConfig {
    match bind.is_loopback() {
        false => PortmapperConfig::default(),
        true => PortmapperConfig::Disabled,
    }
}

/// What the key-handling half of a bind needs; all owned, so it can move to
/// the bind thread.
struct KeyedBind {
    signing_seed: HeldSeed,
    relay_urls: Vec<iroh::RelayUrl>,
    lookup: MemoryLookup,
    open: OpenConnections,
    transport_config: QuicTransportConfig,
    lan: Option<super::lan::Lan>,
    bind: BindIps,
    port: Option<u16>,
    steps: Vec<EndpointStep>,
}

/// iroh's endpoint bind, boxed where it is made: the same allocation the
/// carrier residue test's baseline builds.
type Binding = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<iroh::Endpoint, iroh::endpoint::BindError>> + Send>,
>;

impl KeyedBind {
    /// The peer id and the endpoint bind, still to be polled. Every use of
    /// the seed is here; it is cleared before this returns.
    fn start(self) -> Result<(PeerID, Binding), TransportError> {
        let Self {
            signing_seed,
            relay_urls,
            lookup,
            open,
            transport_config,
            lan,
            bind,
            port,
            steps,
        } = self;
        let peer_id = PeerID::from_bytes(
            iroh::SecretKey::from_bytes(&signing_seed)
                .public()
                .as_bytes(),
        )
        .map_err(|error| TransportError::Backend(format!("transport key: {error}")))?;
        let invalid = |e: iroh::endpoint::InvalidSocketAddr| {
            TransportError::Backend(format!("bind address: {e}"))
        };
        // iroh's builder carries the secret key by value: built in a
        // statement with no await and boxed, so it lives in its own
        // allocation, and the held seed is cleared once iroh has the key
        // (ruling 51).
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Custom(relay_urls.into_iter().collect()))
            .address_lookup(lookup)
            .secret_key(iroh::SecretKey::from_bytes(&signing_seed))
            .transport_config(transport_config)
            .hooks(open);
        let mut endpoint = if let Some(lan) = lan {
            // Minimal still installs two wildcard IP transports by default.
            endpoint
                .clear_ip_transports()
                .relay_mode(iroh::RelayMode::Disabled)
                .portmapper_config(PortmapperConfig::Disabled)
                .bind_addr_with_opts(
                    std::net::SocketAddr::new(lan.0.addr(), port.unwrap_or(0)),
                    BindOpts::default()
                        .set_prefix_len(lan.0.prefix_len())
                        .set_is_default_route(false)
                        .set_is_required(true),
                )
                .map_err(invalid)?
        } else {
            endpoint
                .portmapper_config(portmapper(bind))
                .bind_addr(SocketAddrV4::new(bind.v4, port.unwrap_or(0)))
                .map_err(invalid)?
                // Required only where this host has IPv6 at that address
                // (`BindIps::v6_available`); iroh skips a bind that is not.
                .bind_addr_with_opts(
                    SocketAddrV6::new(bind.v6, port.unwrap_or(0), 0, 0),
                    BindOpts::default().set_is_required(bind.v6_available()),
                )
                .map_err(invalid)?
        };
        for step in steps {
            endpoint = step(endpoint);
        }
        drop(signing_seed);
        let binding: Binding = Box::pin(endpoint.bind());
        Ok((peer_id, binding))
    }

    /// The key handling and the endpoint bind, polled on a fresh thread
    /// through the current runtime's handle; the thread exits with its stack.
    async fn on_own_thread(self) -> Result<(PeerID, iroh::Endpoint), TransportError> {
        let port = self.port;
        let handle = tokio::runtime::Handle::current();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("iroh-bind".into())
            .spawn(move || {
                let bound = self.start().and_then(|(peer_id, binding)| {
                    Ok((
                        peer_id,
                        handle.block_on(binding).map_err(|e| bind_error(e, port))?,
                    ))
                });
                let _ = tx.send(bound);
            })
            .map_err(|e| TransportError::Backend(format!("bind thread: {e}")))?;
        rx.await
            .map_err(|_| TransportError::Backend("bind thread ended without a result".into()))?
    }
}

async fn bind(builder: IrohTransportBuilder<'_>) -> Result<IrohTransport, TransportError> {
    let IrohTransportBuilder {
        signing_seed,
        alpns,
        blobs,
        relay_urls,
        lan_ip,
        extra_lookup,
        bind,
        bind_port,
        network_id,
        keep_alive,
        max_idle_timeout,
        outcome_capacity,
        steps,
        bind_thread,
        bind_wipe,
        segmentation_offload,
    } = builder;
    let lan = lan_ip
        .map(|ip| super::lan::Lan::local(ip, !relay_urls.is_empty() || extra_lookup))
        .transpose()?;
    let lookup = MemoryLookup::new();
    let open = OpenConnections::default();
    let keyed = KeyedBind {
        signing_seed,
        relay_urls,
        lookup: lookup.clone(),
        open: open.clone(),
        transport_config: quic_config(keep_alive, max_idle_timeout, segmentation_offload)?,
        bind,
        lan,
        port: bind_port,
        steps,
    };
    let (peer_id, endpoint) = match bind_thread {
        true => keyed.on_own_thread().await?,
        false => {
            let (peer_id, binding) = keyed.start()?;
            (
                peer_id,
                binding.await.map_err(|e| bind_error(e, bind_port))?,
            )
        },
    };
    wipe_stack(bind_wipe);

    let protocols = Protocols::default();
    let queues = AcceptQueues::default();
    for alpn in &alpns {
        protocols.insert(
            &endpoint,
            salted_alpn(alpn.as_bytes(), &network_id),
            Arc::new(queues.unbounded(alpn, peer_id)),
        );
    }
    if let Some(handler) = BlobHandler::from_serving(blobs) {
        protocols.insert(
            &endpoint,
            salted_alpn(iroh_blobs::ALPN, &network_id),
            Arc::new(handler),
        );
    }
    let outcomes = Outcomes::new(outcome_capacity);
    let accept_loop = protocols::spawn(endpoint.clone(), protocols.clone(), outcomes.clone());
    Ok(IrohTransport {
        signing: Arc::new(endpoint.clone()),
        endpoint,
        peer_id,
        network_id,
        lan,
        lookup,
        queues,
        protocols,
        open,
        outcomes,
        _accept_loop: accept_loop,
    })
}

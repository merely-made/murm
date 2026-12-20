use std::path::PathBuf;
use std::time::Duration;

use identity::Ed25519Keypair;
use retinue::endpoint::NetworkStampPolicy;

use super::{ANNOUNCE_INTERVAL, CONNECT_TIMEOUT, ReticulumInterface, ReticulumTransport};
use crate::{Alpn, TransportError};

pub struct ReticulumTransportBuilder<'a> {
    master: &'a Ed25519Keypair,
    alpns: Vec<Alpn>,
    announced: Vec<Alpn>,
    watched: Vec<Alpn>,
    interfaces: Vec<ReticulumInterface>,
    announce_interval: Duration,
    connect_timeout: Duration,
    link_mtu: Option<u32>,
    reliable_links: bool,
    reliable_initial_rtt: Option<Duration>,
    reliable_max_window: Option<u32>,
    network_stamps: Option<NetworkStampPolicy>,
    stamp_storage: Option<PathBuf>,
}

impl<'a> ReticulumTransportBuilder<'a> {
    pub fn new(master: &'a Ed25519Keypair) -> Self {
        Self {
            master,
            alpns: Vec::new(),
            announced: Vec::new(),
            watched: Vec::new(),
            interfaces: Vec::new(),
            announce_interval: ANNOUNCE_INTERVAL,
            connect_timeout: CONNECT_TIMEOUT,
            link_mtu: None,
            reliable_links: false,
            reliable_initial_rtt: None,
            reliable_max_window: None,
            network_stamps: None,
            stamp_storage: None,
        }
    }

    pub fn alpns(mut self, alpns: Vec<Alpn>) -> Self {
        self.alpns = alpns;
        self
    }

    pub fn announce_alpns(mut self, alpns: Vec<Alpn>) -> Self {
        self.announced = alpns;
        self
    }

    pub fn watch_alpns(mut self, alpns: Vec<Alpn>) -> Self {
        self.watched = alpns;
        self
    }

    pub fn interfaces(mut self, interfaces: Vec<ReticulumInterface>) -> Self {
        self.interfaces = interfaces;
        self
    }

    pub fn announce_interval(mut self, interval: Duration) -> Self {
        self.announce_interval = interval;
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn link_mtu(mut self, mtu: u32) -> Self {
        self.link_mtu = Some(mtu);
        self
    }

    pub fn reliable_links(mut self, reliable: bool) -> Self {
        self.reliable_links = reliable;
        self
    }

    pub fn reliable_initial_rtt(mut self, rtt: Duration) -> Self {
        self.reliable_initial_rtt = Some(rtt);
        self
    }

    pub fn reliable_max_window(mut self, frames: u32) -> Self {
        self.reliable_max_window = Some(frames);
        self
    }

    pub fn network_stamps(mut self, policy: NetworkStampPolicy) -> Self {
        self.network_stamps = Some(policy);
        self
    }

    pub fn stamp_storage(mut self, storage: impl Into<PathBuf>) -> Self {
        self.stamp_storage = Some(storage.into());
        self
    }

    pub async fn bind(self) -> Result<ReticulumTransport, TransportError> {
        ReticulumTransport::bind_inner(
            self.master,
            self.alpns,
            self.announced,
            self.watched,
            self.interfaces,
            self.announce_interval,
            self.connect_timeout,
            self.link_mtu,
            self.reliable_links,
            self.reliable_initial_rtt,
            self.reliable_max_window,
            self.network_stamps,
            self.stamp_storage,
        )
        .await
    }
}

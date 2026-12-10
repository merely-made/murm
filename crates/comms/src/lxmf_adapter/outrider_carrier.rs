// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`OutriderCarrier`]: an [`LxmfCarrier`] backed by outrider over a retinue endpoint.
//!
//! The endpoint is the LXMF identity's own. The carrier registers `lxmf.delivery` on
//! it, reads its announcements to learn correspondents, and accepts its Resource
//! sessions to receive, so nothing else may read either.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use outrider::{
    DEFAULT_MAX_MESSAGE_BYTES, DeliveredCache, DeliveryAnnounce, LxmfPayload, ReceivedDirect,
    StampCost, Verification, announce_delivery, delivery_destination,
    receive_direct_with_stamp_cost, register_delivery, reverify, send_direct_stamped,
};
use retinue::endpoint::{AcceptedResource, Endpoint, PayloadMode, PeerAnnounce};
use retinue::hash::AddressHash;
use retinue::identity::PrivateIdentity;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};
use tokio::task::{JoinHandle, JoinSet};

use super::carrier::{
    LxmfCarriage, LxmfCarrier, LxmfDestination, OutgoingLxmf, ReceivedLxmf, SentLxmf,
};
use crate::adapter::AdapterError;

/// Messages from a source not yet heard announcing, held at once. Past it the oldest goes.
const HELD_MESSAGES: usize = 16;

/// Correspondents' delivery announces kept at once. Past it the least recently heard goes.
const HEARD_ANNOUNCES: usize = 4096;

/// Received messages waiting for the adapter to take them.
const INBOUND_QUEUE: usize = 64;

/// What an [`OutriderCarrier`] is set to.
#[derive(Clone, Debug, PartialEq)]
pub struct OutriderOptions {
    /// The display name this identity's announce carries.
    pub display_name: Option<String>,
    /// The stamp cost this identity's announce asks of a sender, and enforces. `None`
    /// asks none.
    pub stamp_cost: Option<f64>,
    /// Tries a stamp search makes for a correspondent that asks one, before the send fails.
    pub stamp_attempts: u64,
    /// How long a send waits for a correspondent's announce it has not heard, after asking
    /// the network for its path.
    pub announce_wait: Duration,
}

impl Default for OutriderOptions {
    /// No name, no stamp asked, 2^20 stamp tries (sixteen times the expected count at a
    /// cost of 16), and 30 s for an unheard correspondent.
    fn default() -> Self {
        Self {
            display_name: None,
            stamp_cost: None,
            stamp_attempts: 1 << 20,
            announce_wait: Duration::from_secs(30),
        }
    }
}

/// An [`LxmfCarrier`] backed by outrider: direct delivery over a retinue endpoint.
pub struct OutriderCarrier {
    shared: Arc<Shared>,
    inbound: AsyncMutex<mpsc::Receiver<ReceivedLxmf>>,
    tasks: Vec<JoinHandle<()>>,
}

struct Shared {
    endpoint: Arc<Endpoint>,
    identity: PrivateIdentity,
    destination: AddressHash,
    announce: DeliveryAnnounce,
    display_name: Option<String>,
    stamp_cost: Option<StampCost>,
    stamp_attempts: u64,
    announce_wait: Duration,
    heard: Mutex<HashMap<LxmfDestination, PeerAnnounce>>,
    heard_changed: Notify,
    delivered: DeliveredCache,
    held: Mutex<VecDeque<ReceivedDirect>>,
}

impl OutriderCarrier {
    /// Register `lxmf.delivery` for `identity` on `endpoint`, announce it once, and start
    /// learning correspondents and receiving.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when `identity` is not the one `endpoint` was built from,
    /// the stamp cost is not a finite number, the announce cannot be encoded, or there is
    /// no tokio runtime to run on.
    pub fn start(
        endpoint: Arc<Endpoint>,
        identity: PrivateIdentity,
        options: OutriderOptions,
    ) -> Result<Self, AdapterError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| backend("an OutriderCarrier starts inside a tokio runtime"))?;
        if identity.public() != endpoint.identity() {
            return Err(backend(
                "the identity is not the one the endpoint was built from",
            ));
        }
        let stamp_cost = options
            .stamp_cost
            .map(|cost| {
                StampCost::from_f64(cost).ok_or_else(|| backend("a stamp cost is a finite number"))
            })
            .transpose()?;
        let announce = DeliveryAnnounce {
            display_name: options.display_name.clone().map(String::into_bytes),
            stamp_cost,
        };
        let destination = register_delivery(&endpoint, &announce).map_err(backend)?;
        announce_delivery(&endpoint, &announce).map_err(backend)?;
        let shared = Arc::new(Shared {
            endpoint,
            identity,
            destination,
            announce,
            display_name: options.display_name,
            stamp_cost,
            stamp_attempts: options.stamp_attempts,
            announce_wait: options.announce_wait,
            heard: Mutex::new(HashMap::new()),
            heard_changed: Notify::new(),
            delivered: DeliveredCache::default(),
            held: Mutex::new(VecDeque::new()),
        });
        let (inbound_tx, inbound) = mpsc::channel(INBOUND_QUEUE);
        let tasks = vec![
            runtime.spawn(watch_announces(Arc::clone(&shared), inbound_tx.clone())),
            runtime.spawn(accept_links(Arc::clone(&shared), inbound_tx)),
        ];
        Ok(Self {
            shared,
            inbound: AsyncMutex::new(inbound),
            tasks,
        })
    }

    /// Announce this identity's delivery destination again.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when the announce cannot be encoded.
    pub fn announce(&self) -> Result<(), AdapterError> {
        announce_delivery(&self.shared.endpoint, &self.shared.announce).map_err(backend)
    }
}

impl Drop for OutriderCarrier {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[async_trait]
impl LxmfCarrier for OutriderCarrier {
    fn destination(&self) -> LxmfDestination {
        *self.shared.destination.as_bytes()
    }

    fn display_name(&self, destination: &LxmfDestination) -> Option<String> {
        if destination == self.shared.destination.as_bytes() {
            return self.shared.display_name.clone();
        }
        let app_data = lock(&self.shared.heard).get(destination)?.app_data.clone();
        DeliveryAnnounce::decode(&app_data)
            .ok()?
            .display_name
            .and_then(|name| String::from_utf8(name).ok())
    }

    async fn send(&self, message: OutgoingLxmf) -> Result<SentLxmf, AdapterError> {
        let peer = self.shared.peer(message.destination).await?;
        let payload = LxmfPayload::text(message.timestamp, message.title, message.content);
        // The seed only spreads a search's starting points; a message id is unique to its
        // sender, so zero serves.
        let receipt = send_direct_stamped(
            &self.shared.endpoint,
            &self.shared.identity,
            &peer,
            &payload,
            [0; 32],
            self.shared.stamp_attempts,
        )
        .await
        .map_err(backend)?;
        Ok(SentLxmf {
            message_id: receipt.message_id,
            carriage: carriage(receipt.mode),
            proved: receipt.delivered,
            packed: receipt.packed,
        })
    }

    async fn receive(&self) -> Result<ReceivedLxmf, AdapterError> {
        self.inbound
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| backend("the LXMF carrier has stopped"))
    }
}

impl Shared {
    /// The announce of the correspondent at `destination`, asking the network for its path
    /// and waiting for it when it has not been heard.
    async fn peer(&self, destination: LxmfDestination) -> Result<PeerAnnounce, AdapterError> {
        let deadline = tokio::time::Instant::now() + self.announce_wait;
        let mut asked = false;
        loop {
            // Made before the look, so an announce heard in between still wakes it.
            let changed = self.heard_changed.notified();
            if let Some(peer) = lock(&self.heard).get(&destination) {
                return Ok(peer.clone());
            }
            if !asked {
                self.endpoint
                    .request_path(AddressHash::from_bytes(destination));
                asked = true;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(backend("the correspondent was not heard announcing"));
            }
        }
    }

    /// Keep a correspondent's delivery announce, forgetting the least recently heard past
    /// the bound.
    fn hear(&self, announce: PeerAnnounce) {
        let mut heard = lock(&self.heard);
        let source = *announce.destination.as_bytes();
        if heard.len() >= HEARD_ANNOUNCES && !heard.contains_key(&source) {
            let oldest = heard
                .iter()
                .min_by_key(|(_, kept)| kept.sequence)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                heard.remove(&oldest);
            }
        }
        heard.insert(source, announce);
        drop(heard);
        self.heard_changed.notify_waiters();
    }

    /// Hold a message whose source has not announced, then release whatever its source's
    /// announce, if it came meanwhile, now verifies.
    fn hold(&self, received: ReceivedDirect) -> Vec<ReceivedLxmf> {
        let source = received.message.source;
        {
            let mut held = lock(&self.held);
            held.push_back(received);
            if held.len() > HELD_MESSAGES {
                held.pop_front();
            }
        }
        self.release(source)
    }

    /// The held messages from `source` that its announce now verifies and that are new.
    fn release(&self, source: LxmfDestination) -> Vec<ReceivedLxmf> {
        let ready = {
            let mut held = lock(&self.held);
            let (ready, rest): (VecDeque<_>, VecDeque<_>) = held
                .drain(..)
                .partition(|waiting| waiting.message.source == source);
            *held = rest;
            ready
        };
        let mut released = Vec::new();
        for waiting in ready {
            match reverify(&self.endpoint, &waiting.message).0 {
                Verification::Verified => {
                    if self
                        .delivered
                        .admit(waiting.message.message_id, unix_seconds())
                    {
                        released.push(received(&waiting));
                    }
                },
                Verification::SourceUnknown => lock(&self.held).push_back(waiting),
                Verification::SignatureInvalid => {},
            }
        }
        released
    }

    /// Receive one accepted link's message. A message outrider refuses (a resend, a bad
    /// signature, a short stamp, another destination) was dropped there, proved or not as
    /// stock would, and yields nothing.
    async fn receive_link(&self, accepted: AcceptedResource) -> Vec<ReceivedLxmf> {
        let Ok(arrived) = receive_direct_with_stamp_cost(
            &self.endpoint,
            accepted,
            &self.delivered,
            DEFAULT_MAX_MESSAGE_BYTES,
            self.stamp_cost,
        )
        .await
        else {
            return Vec::new();
        };
        match arrived.verification {
            Verification::Verified => vec![received(&arrived)],
            _ => self.hold(arrived),
        }
    }
}

/// Learn correspondents from the endpoint's announces, releasing what each one verifies.
async fn watch_announces(shared: Arc<Shared>, inbound: mpsc::Sender<ReceivedLxmf>) {
    while let Ok(heard) = shared.endpoint.next_announcement().await {
        if heard.destination != delivery_destination(&heard.identity) {
            continue;
        }
        let source = *heard.destination.as_bytes();
        shared.hear(heard);
        for message in shared.release(source) {
            if inbound.send(message).await.is_err() {
                return;
            }
        }
    }
}

/// Receive every link the endpoint accepts, each in a task of its own, so one that stalls
/// holds only itself.
async fn accept_links(shared: Arc<Shared>, inbound: mpsc::Sender<ReceivedLxmf>) {
    let mut receiving = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = shared.endpoint.accept_resource() => accepted,
            Some(_) = receiving.join_next(), if !receiving.is_empty() => continue,
        };
        let Ok(accepted) = accepted else {
            return;
        };
        let shared = Arc::clone(&shared);
        let inbound = inbound.clone();
        receiving.spawn(async move {
            for message in shared.receive_link(accepted).await {
                if inbound.send(message).await.is_err() {
                    return;
                }
            }
        });
    }
}

fn received(arrived: &ReceivedDirect) -> ReceivedLxmf {
    let message = &arrived.message;
    ReceivedLxmf {
        message_id: message.message_id,
        source: message.source,
        destination: message.destination,
        title: message.payload.title.clone(),
        content: message.payload.content.clone(),
        timestamp: message.payload.timestamp,
        carriage: carriage(arrived.mode),
        packed: arrived.packed.clone(),
    }
}

fn carriage(mode: PayloadMode) -> LxmfCarriage {
    match mode {
        PayloadMode::Data => LxmfCarriage::Packet,
        PayloadMode::Resource => LxmfCarriage::Resource,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn backend(error: impl ToString) -> AdapterError {
    AdapterError::Backend(error.to_string())
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

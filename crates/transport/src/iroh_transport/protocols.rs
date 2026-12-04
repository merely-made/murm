// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The protocol table and accept loop `IrohTransport` runs on its own
//! endpoint, in place of p2panda-net's endpoint actor.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use iroh::endpoint::Incoming;
use iroh::protocol::DynProtocolHandler;
use tokio::task::JoinHandle;

use super::outcome::Outcomes;

type Table = BTreeMap<Vec<u8>, (u64, Arc<dyn DynProtocolHandler>)>;

/// Handlers by the exact ALPN negotiated on the wire.
#[derive(Clone, Default)]
pub(crate) struct Protocols {
    table: Arc<RwLock<Table>>,
    registrations: Arc<AtomicU64>,
}

impl Protocols {
    /// Register `handler` for `wire_alpn`, replacing any earlier one, and
    /// tell iroh to offer it. Returns the registration's id, unique here.
    pub(crate) fn insert(
        &self,
        endpoint: &iroh::Endpoint,
        wire_alpn: Vec<u8>,
        handler: Arc<dyn DynProtocolHandler>,
    ) -> u64 {
        let registration = self.registrations.fetch_add(1, Ordering::Relaxed);
        let mut table = self.table.write().unwrap();
        table.insert(wire_alpn, (registration, handler));
        endpoint.set_alpns(table.keys().cloned().collect());
        registration
    }

    /// Withdraw the handler for `wire_alpn`, and stop offering it. Returns
    /// whether one was registered.
    pub(crate) fn remove(&self, endpoint: &iroh::Endpoint, wire_alpn: &[u8]) -> bool {
        let mut table = self.table.write().unwrap();
        let removed = table.remove(wire_alpn).is_some();
        endpoint.set_alpns(table.keys().cloned().collect());
        removed
    }

    /// [`remove`](Self::remove), only while `registration` is still the one
    /// registered.
    pub(crate) fn remove_registration(
        &self,
        endpoint: &iroh::Endpoint,
        wire_alpn: &[u8],
        registration: u64,
    ) -> bool {
        let mut table = self.table.write().unwrap();
        let current = table
            .get(wire_alpn)
            .is_some_and(|(id, _)| *id == registration);
        if current {
            table.remove(wire_alpn);
            endpoint.set_alpns(table.keys().cloned().collect());
        }
        current
    }

    fn get(&self, wire_alpn: &[u8]) -> Option<Arc<dyn DynProtocolHandler>> {
        let table = self.table.read().unwrap();
        table.get(wire_alpn).map(|(_, handler)| Arc::clone(handler))
    }
}

/// Aborts the accept loop when the transport goes.
pub(crate) struct AcceptLoop(JoinHandle<()>);

impl Drop for AcceptLoop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Accept every incoming connection on `endpoint` until it closes, each in
/// its own task, as p2panda-net's endpoint actor did.
pub(crate) fn spawn(
    endpoint: iroh::Endpoint,
    protocols: Protocols,
    outcomes: Outcomes,
) -> AcceptLoop {
    AcceptLoop(tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            tokio::spawn(handle(incoming, protocols.clone(), outcomes.clone()));
        }
    }))
}

async fn handle(incoming: Incoming, protocols: Protocols, outcomes: Outcomes) {
    let Ok(mut accepting) = incoming.accept() else {
        return;
    };
    let Ok(alpn) = accepting.alpn().await else {
        return;
    };
    let Some(handler) = protocols.get(&alpn) else {
        tracing::debug!("ignoring connection: unsupported ALPN");
        return;
    };
    let Ok(connection) = handler.on_accepting(accepting).await else {
        return;
    };
    outcomes.inbound(&connection);
    let _ = handler.accept(connection).await;
}

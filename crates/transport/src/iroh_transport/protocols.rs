// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The protocol table and accept loop `IrohTransport` runs on its own
//! endpoint, in place of p2panda-net's endpoint actor.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use iroh::endpoint::Incoming;
use iroh::protocol::DynProtocolHandler;
use tokio::task::JoinHandle;

use super::outcome::Outcomes;

type Table = BTreeMap<Vec<u8>, Arc<dyn DynProtocolHandler>>;

/// Handlers by the exact ALPN negotiated on the wire.
#[derive(Clone, Default)]
pub(crate) struct Protocols {
    table: Arc<RwLock<Table>>,
}

impl Protocols {
    /// Register `handler` for `wire_alpn`, replacing any earlier one, and
    /// tell iroh to offer it.
    pub(crate) fn insert(
        &self,
        endpoint: &iroh::Endpoint,
        wire_alpn: Vec<u8>,
        handler: Arc<dyn DynProtocolHandler>,
    ) {
        let mut table = self.table.write().unwrap();
        table.insert(wire_alpn, handler);
        endpoint.set_alpns(table.keys().cloned().collect());
    }

    /// Withdraw the handler for `wire_alpn`, and stop offering it. Returns
    /// whether one was registered.
    pub(crate) fn remove(&self, endpoint: &iroh::Endpoint, wire_alpn: &[u8]) -> bool {
        let mut table = self.table.write().unwrap();
        let removed = table.remove(wire_alpn).is_some();
        endpoint.set_alpns(table.keys().cloned().collect());
        removed
    }

    fn get(&self, wire_alpn: &[u8]) -> Option<Arc<dyn DynProtocolHandler>> {
        self.table.read().unwrap().get(wire_alpn).cloned()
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

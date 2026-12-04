// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`IrohCarrier`]: `IrohTransport` as the overlay's [`Carrier`].
//!
//! A newtype because neither the trait (`murm-overlay`) nor the type
//! (`mere-transport`) is this crate's (murm_under_p2mere D14).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{FutureExt, StreamExt};
use iroh::EndpointAddr;
use iroh::endpoint::{Accepting, Connection, QuicTransportConfig};
use iroh::protocol::{AcceptError, DynProtocolHandler, ProtocolHandler};
use murm_overlay::address_book::report::ConnectionOutcome as Outcome;
use murm_overlay::iroh_endpoint::{
    Carrier, CarrierError, ConnectionDirection, ConnectionReport, RegistrationId, Signer,
};
use murm_overlay::{NetworkId, NodeId};
use p2panda_core::Signature;
use tokio_stream::wrappers::BroadcastStream;
use transport::{ConnectionOutcome, IrohTransport};

/// The overlay's view of an [`IrohTransport`]: it registers and dials the
/// exact, already-salted ALPNs the overlay hands it, and its connection
/// outcomes feed the overlay's address book (decision 8).
#[derive(Clone, Debug)]
pub struct IrohCarrier(pub Arc<IrohTransport>);

impl IrohCarrier {
    /// Signs the overlay's address records with the key the transport's
    /// endpoint already holds (decision 2). Once the transport is gone it
    /// signs nothing, and no record is made.
    pub fn signer(&self) -> Signer {
        let signer = self.0.address_signer();
        Arc::new(move |bytes| {
            signer
                .sign(bytes)
                .map(|bytes| Signature::from_bytes(&bytes))
        })
    }
}

impl Carrier for IrohCarrier {
    fn endpoint(&self) -> iroh::Endpoint {
        self.0.endpoint().clone()
    }

    fn network_id(&self) -> NetworkId {
        self.0.network_id()
    }

    fn accept(&self, wire_alpn: Vec<u8>, handler: Box<dyn DynProtocolHandler>) -> RegistrationId {
        RegistrationId(self.0.accept_protocol_exact(&wire_alpn, Mounted(handler)))
    }

    fn stop_accepting(&self, wire_alpn: &[u8], registration: RegistrationId) {
        self.0.stop_registration(wire_alpn, registration.0);
    }

    fn connect(
        &self,
        addr: EndpointAddr,
        wire_alpn: Vec<u8>,
        config: Option<QuicTransportConfig>,
    ) -> BoxFuture<'_, Result<Connection, CarrierError>> {
        async move {
            self.0
                .connect_addr(addr, &wire_alpn, config)
                .await
                .map_err(|error| Box::new(error) as CarrierError)
        }
        .boxed()
    }

    fn outcomes(&self) -> BoxStream<'static, ConnectionReport> {
        BroadcastStream::new(self.0.outcomes())
            .filter_map(|outcome| async move { report(&*outcome.ok()?) })
            .boxed()
    }
}

/// The carrier's record as the overlay reads it.
fn report(outcome: &ConnectionOutcome) -> Option<ConnectionReport> {
    Some(ConnectionReport {
        node_id: NodeId::from_bytes(&outcome.peer.to_bytes()).ok()?,
        direction: match outcome.direction {
            transport::ConnectionDirection::Inbound => ConnectionDirection::Inbound,
            transport::ConnectionDirection::Outbound => ConnectionDirection::Outbound,
        },
        outcome: match outcome.succeeded {
            true => Outcome::Successful,
            false => Outcome::Failed,
        },
        observed: outcome.observed.clone(),
    })
}

/// An overlay protocol handler, as the carrier's table takes one.
#[derive(Debug)]
struct Mounted(Box<dyn DynProtocolHandler>);

impl ProtocolHandler for Mounted {
    async fn on_accepting(&self, accepting: Accepting) -> Result<Connection, AcceptError> {
        DynProtocolHandler::on_accepting(&*self.0, accepting).await
    }

    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        DynProtocolHandler::accept(&*self.0, connection).await
    }

    async fn shutdown(&self) {
        DynProtocolHandler::shutdown(&*self.0).await;
    }
}

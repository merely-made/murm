// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Which Reticulum endpoint a graph binds (layer_map D6, phase Radio keys).
//!
//! A graph with an interface to itself binds an endpoint of its own, from
//! its carrier key, as on iroh (persona document D72). Graphs that share a
//! radio share the device alias: one endpoint bound to an unassociated key
//! no document lists, kept across starts, on which each graph's host proves
//! its own key inside the link. A setting per graph, [`RadioEndpoint`],
//! picks which; unset, it follows whether the graph has an interface of its
//! own. The host keeps it in the graph's [`GraphRadio`], beside the graph's
//! own interfaces, and keeps the alias.

use std::sync::Arc;

use identity::Ed25519Keypair;
use serde::{Deserialize, Serialize};
use transport::{
    ReticulumInterface, ReticulumTransport, ReticulumTransportBuilder, Transport, TransportError,
};

use super::host::SpaceHostBuilder;
use super::shared::SharedCarrier;
use crate::sync_lane::space_sync_alpn;

/// Which Reticulum endpoint a graph binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadioEndpoint {
    /// An endpoint of the graph's own, bound to its carrier key, on the
    /// graph's own interfaces.
    Own,
    /// The device alias, which the graphs on a shared radio share.
    SharedAlias,
}

/// One graph's Reticulum: the interfaces that are the graph's own, and the
/// setting that picks its endpoint.
///
/// A host states that a graph has an interface to itself by listing it
/// here, not under the alias: a TCP interface with
/// [`interface`](Self::interface), or a packet interface it will attach to
/// the graph's endpoint with [`packet_interface`](Self::packet_interface).
#[derive(Clone, Debug, Default)]
pub struct GraphRadio {
    interfaces: Vec<ReticulumInterface>,
    packet_interface: bool,
    endpoint: Option<RadioEndpoint>,
}

impl GraphRadio {
    /// A graph with no interface of its own and the setting unset.
    pub fn new() -> Self {
        Self::default()
    }

    /// A TCP interface only this graph uses.
    #[must_use]
    pub fn interface(mut self, interface: ReticulumInterface) -> Self {
        self.interfaces.push(interface);
        self
    }

    /// A packet interface only this graph uses, which the host attaches to
    /// the graph's endpoint after binding it, since the radio's driver is
    /// the host's ([`ReticulumTransport::attach_packet_interface`]).
    #[must_use]
    pub fn packet_interface(mut self) -> Self {
        self.packet_interface = true;
        self
    }

    /// Set which endpoint the graph binds, whatever its interfaces.
    #[must_use]
    pub fn endpoint(mut self, endpoint: RadioEndpoint) -> Self {
        self.endpoint = Some(endpoint);
        self
    }

    /// Whether the graph has an interface of its own.
    pub fn has_interface_of_its_own(&self) -> bool {
        self.packet_interface || !self.interfaces.is_empty()
    }

    /// The endpoint the graph binds: the setting, or, unset, its own where it
    /// has an interface of its own and the alias where it has none.
    pub fn chosen(&self) -> RadioEndpoint {
        self.endpoint.unwrap_or(if self.has_interface_of_its_own() {
            RadioEndpoint::Own
        } else {
            RadioEndpoint::SharedAlias
        })
    }

    /// Bind the endpoint the setting picks.
    ///
    /// For [`RadioEndpoint::Own`], `own` is a builder the host starts from
    /// the graph's carrier key with its own options; this gives it the
    /// graph's interfaces alone and [`space_sync_alpn`], and binds it. A
    /// graph set to the alias binds none of its interfaces; one set to its
    /// own endpoint with none of its own gets an endpoint the host must
    /// attach an interface to. For [`RadioEndpoint::SharedAlias`] it returns
    /// `alias`, the device's.
    ///
    /// # Errors
    /// The bind's own error, or [`TransportError::Backend`] when the graph
    /// is set to the alias and the device has none.
    pub async fn bind(
        &self,
        own: ReticulumTransportBuilder<'_>,
        alias: Option<&SharedCarrier<ReticulumTransport>>,
    ) -> Result<RadioLeg, TransportError> {
        match self.chosen() {
            RadioEndpoint::Own => {
                let carrier = own
                    .alpns(vec![space_sync_alpn()])
                    .interfaces(self.interfaces.clone())
                    .bind()
                    .await?;
                Ok(RadioLeg::Own(Arc::new(carrier)))
            },
            RadioEndpoint::SharedAlias => {
                alias.cloned().map(RadioLeg::SharedAlias).ok_or_else(|| {
                    TransportError::Backend(
                        "the graph is set to the alias, and there is none".into(),
                    )
                })
            },
        }
    }
}

/// The Reticulum endpoint a graph's host serves on, as
/// [`GraphRadio::bind`] picked it.
#[derive(Clone)]
pub enum RadioLeg {
    /// An endpoint of the graph's own.
    Own(Arc<ReticulumTransport>),
    /// The device alias.
    SharedAlias(SharedCarrier<ReticulumTransport>),
}

impl std::fmt::Debug for RadioLeg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadioLeg")
            .field("endpoint", &self.endpoint())
            .field("local", &self.carrier().local_peer_id())
            .finish()
    }
}

impl RadioLeg {
    /// The endpoint.
    pub fn carrier(&self) -> &Arc<ReticulumTransport> {
        match self {
            Self::Own(carrier) => carrier,
            Self::SharedAlias(alias) => alias.carrier(),
        }
    }

    /// Which endpoint it is.
    pub fn endpoint(&self) -> RadioEndpoint {
        match self {
            Self::Own(_) => RadioEndpoint::Own,
            Self::SharedAlias(_) => RadioEndpoint::SharedAlias,
        }
    }
}

impl SpaceHostBuilder {
    /// Serve on a graph's Reticulum endpoint through Noise, proving `key`:
    /// [`noise`](Self::noise) on an endpoint of its own,
    /// [`shared`](Self::shared) on the alias, which needs the host's
    /// [`graph_name`](Self::graph_name).
    #[must_use]
    pub fn radio(self, leg: &RadioLeg, key: Ed25519Keypair) -> Self {
        match leg {
            RadioLeg::Own(carrier) => self.noise(Arc::clone(carrier), key),
            RadioLeg::SharedAlias(alias) => self.shared(alias, key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp() -> ReticulumInterface {
        ReticulumInterface::TcpClient {
            addr: "127.0.0.1:4242".parse().unwrap(),
        }
    }

    #[test]
    fn unset_it_is_own_where_the_graph_has_an_interface_of_its_own() {
        assert_eq!(GraphRadio::new().chosen(), RadioEndpoint::SharedAlias);
        assert_eq!(
            GraphRadio::new().interface(tcp()).chosen(),
            RadioEndpoint::Own
        );
        assert_eq!(
            GraphRadio::new().packet_interface().chosen(),
            RadioEndpoint::Own
        );
    }

    #[test]
    fn set_it_holds_whatever_the_interfaces() {
        let shared = GraphRadio::new()
            .interface(tcp())
            .endpoint(RadioEndpoint::SharedAlias);
        assert_eq!(shared.chosen(), RadioEndpoint::SharedAlias);
        let own = GraphRadio::new().endpoint(RadioEndpoint::Own);
        assert_eq!(own.chosen(), RadioEndpoint::Own);
    }

    #[test]
    fn the_setting_reads_and_writes_as_a_word() {
        let text = serde_json::to_string(&RadioEndpoint::SharedAlias).unwrap();
        assert_eq!(text, "\"shared_alias\"");
        let own: RadioEndpoint = serde_json::from_str("\"own\"").unwrap();
        assert_eq!(own, RadioEndpoint::Own);
    }
}

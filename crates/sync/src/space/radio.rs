use std::sync::Arc;

use identity::Ed25519Keypair;
use serde::{Deserialize, Serialize};
use transport::{
    ReticulumInterface, ReticulumTransport, ReticulumTransportBuilder, Transport, TransportError,
};

use super::host::SpaceHostBuilder;
use super::shared::SharedCarrier;
use crate::sync_lane::space_sync_alpn;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadioEndpoint {
    Own,
    SharedAlias,
}

#[derive(Clone, Debug, Default)]
pub struct GraphRadio {
    interfaces: Vec<ReticulumInterface>,
    packet_interface: bool,
    endpoint: Option<RadioEndpoint>,
}

impl GraphRadio {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn interface(mut self, interface: ReticulumInterface) -> Self {
        self.interfaces.push(interface);
        self
    }

    #[must_use]
    pub fn packet_interface(mut self) -> Self {
        self.packet_interface = true;
        self
    }

    #[must_use]
    pub fn endpoint(mut self, endpoint: RadioEndpoint) -> Self {
        self.endpoint = Some(endpoint);
        self
    }

    pub fn has_interface_of_its_own(&self) -> bool {
        self.packet_interface || !self.interfaces.is_empty()
    }

    pub fn chosen(&self) -> RadioEndpoint {
        self.endpoint.unwrap_or(if self.has_interface_of_its_own() {
            RadioEndpoint::Own
        } else {
            RadioEndpoint::SharedAlias
        })
    }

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

#[derive(Clone)]
pub enum RadioLeg {
    Own(Arc<ReticulumTransport>),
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
    pub fn carrier(&self) -> &Arc<ReticulumTransport> {
        match self {
            Self::Own(carrier) => carrier,
            Self::SharedAlias(alias) => alias.carrier(),
        }
    }

    pub fn endpoint(&self) -> RadioEndpoint {
        match self {
            Self::Own(_) => RadioEndpoint::Own,
            Self::SharedAlias(_) => RadioEndpoint::SharedAlias,
        }
    }
}

impl SpaceHostBuilder {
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

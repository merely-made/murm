use futures_util::StreamExt;
use iroh::address_lookup::{AddressLookup, EndpointData, UserData};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use p2panda_core::Hash;
use ractor::thread_local::ThreadLocalActor;
use ractor::{ActorProcessingErr, ActorRef};
use tokio::task::JoinHandle;
use tracing::{debug, trace, warn};

use crate::address_book::AddressBook;
use crate::addrs::{AuthenticatedTransportInfo, NodeInfo, NodeTransportInfo, TransportInfo};
use crate::iroh_endpoint::CarrierHandle;
use crate::iroh_endpoint::user_data::UserDataTransportInfo;
use crate::iroh_mdns::MdnsDiscoveryMode;
use crate::utils::{from_verifying_key, to_verifying_key};
use crate::{NetworkId, NodeId};

const MDNS_SERVICE_NAME: &str = "p2pandav1";

#[allow(clippy::large_enum_variant)]
pub enum ToMdns {
    Initialise(iroh::EndpointId, MdnsDiscoveryMode),

    UpdateNodeInfo(NodeInfo),

    DiscoveredEndpointInfo {
        endpoint_id: iroh::EndpointId,
        endpoint_addr: Option<iroh::EndpointAddr>,
        user_data: Option<UserData>,
    },
}

pub struct MdnsState {
    network_id: NetworkId,
    my_node_id: NodeId,
    address_book: AddressBook,
    service: Option<MdnsAddressLookup>,
    handle: Option<JoinHandle<()>>,
}

pub type MdnsActorArgs = (MdnsDiscoveryMode, AddressBook, CarrierHandle);

#[derive(Default)]
pub struct MdnsActor;

impl ThreadLocalActor for MdnsActor {
    type Msg = ToMdns;

    type State = MdnsState;

    type Arguments = MdnsActorArgs;

    async fn pre_start(
        &self,
        myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let (mode, address_book, endpoint) = args;
        let my_node_id = endpoint.node_id();
        let network_id = endpoint.network_id();

        myself.send_message(ToMdns::Initialise(from_verifying_key(my_node_id), mode))?;

        Ok(MdnsState {
            network_id,
            my_node_id,
            address_book,
            service: None,
            handle: None,
        })
    }

    async fn post_stop(
        &self,
        _myself: ActorRef<Self::Msg>,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        if let Some(handle) = &state.handle {
            handle.abort();
        }

        Ok(())
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            ToMdns::Initialise(endpoint_id, mode) => {
                debug!("initialise mdns discovery service in {mode} mode");

                if !mode.is_active() {
                    return Ok(());
                }

                let mdns = MdnsAddressLookup::builder()
                    .advertise(mode.is_active())
                    .service_name(format!(
                        "{}{}",
                        MDNS_SERVICE_NAME,
                        &hex::encode(Hash::digest(state.network_id))[0..32]
                    ))
                    .build(endpoint_id)?;

                let handle = {
                    let myself = myself.clone();

                    let mut stream = mdns.subscribe().await;

                    let mut rx = state
                        .address_book
                        .watch_node_info(
                            state.my_node_id,
                            false,
                        )
                        .await?;

                    tokio::task::spawn(async move {
                        loop {
                            tokio::select! {
                                event = stream.next() => {
                                    match event {
                                        Some(DiscoveryEvent::Discovered { endpoint_info, .. }) => {
                                            let _ = myself.send_message(ToMdns::DiscoveredEndpointInfo {
                                                endpoint_id: endpoint_info.endpoint_id,
                                                user_data: endpoint_info.user_data().cloned(),
                                                endpoint_addr: Some(endpoint_info.into()),
                                            });
                                        }
                                        Some(DiscoveryEvent::Expired { .. }) => {
                                        }
                                        Some(_) => {
                                        }
                                        None => {
                                            myself.stop(Some("mdns stream stopped".into()));
                                        }
                                    }
                                },
                                Some(event) = rx.recv() => {
                                    if let Some(node_info) = event.value {
                                        let _ = myself.send_message(ToMdns::UpdateNodeInfo(node_info));
                                    }
                                }
                            }
                        }
                    })
                };

                state.handle = Some(handle);
                state.service = Some(mdns);
            },
            ToMdns::DiscoveredEndpointInfo {
                endpoint_id,
                endpoint_addr,
                user_data,
            } => {
                let Some(user_data) = user_data else {
                    trace!(
                        %endpoint_id,
                        "ignore discovered endpoint addr, it doesn't contain any user data"
                    );
                    return Ok(());
                };

                match UserDataTransportInfo::try_from(user_data) {
                    Ok(txt) => {
                        let transport_info = AuthenticatedTransportInfo {
                            timestamp: txt.timestamp,
                            signature: txt.signature,
                            addresses: {
                                endpoint_addr
                                    .clone()
                                    .map(|mut addr| {
                                        if let Some(relay_url) = txt.relay_url {
                                            addr = addr.with_relay_url(relay_url);
                                        }
                                        vec![addr.into()]
                                    })
                                    .unwrap_or(vec![])
                            },
                        };

                        if transport_info
                            .verify(&to_verifying_key(endpoint_id))
                            .is_err()
                        {
                            warn!(
                                %endpoint_id,
                                "found invalid transport info coming from iroh's services"
                            );
                            return Ok(());
                        }

                        trace!(%endpoint_id, "discovered new transport info");

                        if let Err(err) = state
                            .address_book
                            .insert_transport_info(
                                to_verifying_key(endpoint_id),
                                transport_info.into(),
                            )
                            .await
                        {
                            warn!(
                                %endpoint_id,
                                "updating address book failed with error: {err:#?}"
                            );
                        }
                    },
                    Err(err) => {
                        trace!(
                            %endpoint_id,
                            "ignore discovered endpoint addr from mdns service, it contains unparseable user data: {err:#?}"
                        );
                        return Ok(());
                    },
                }
            },
            ToMdns::UpdateNodeInfo(node_info) => {
                trace!("received updated node info");
                let Ok(endpoint_addr) = TryInto::<iroh::EndpointAddr>::try_into(node_info.clone())
                else {
                    return Ok(());
                };

                let transport_info = node_info
                    .transports
                    .expect("if there's an endpoint address then there's transport info");

                let TransportInfo::Authenticated(transport_info) = transport_info else {
                    return Ok(());
                };

                if let Ok(user_data) = UserData::try_from(transport_info) {
                    state
                        .service
                        .as_ref()
                        .expect("exists at this point")
                        .publish(&EndpointData::from(endpoint_addr).with_user_data(user_data));
                }
            },
        }

        Ok(())
    }
}

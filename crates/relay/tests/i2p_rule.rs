// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! The I2P-only rule through the relay's rule (layer_map, phase Relay). A
//! native relay once held one iroh carrier, and `I2pRelayService` holds one
//! SAM session, so neither could put I2P beside clearnet. A relay leg now
//! takes any carrier, and I2P reports that its peers learn nothing that
//! links to this host, so a relay with one leg on I2P refuses a clearnet leg
//! unless its owner allows it.

#![cfg(feature = "i2p-transport")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use identity::UnassociatedKeypair;
use murm_relay::{RELAY_PROTOCOL, RelayError, RelayLeg, RelayLegs, RelayService, RelayTarget};
use transport::i2p::fixture::SamFixture;
use transport::i2p::{I2pSession, Key, TunnelProfile};
use transport::i2p_transport::I2pTransport;
use transport::memory::MemoryTransport;
use transport::{IrohTransport, Resolution, Transport};

use support::*;

async fn i2p(fixture: &SamFixture, publish: bool) -> Arc<I2pTransport> {
    let session = I2pSession::create(
        fixture.bridge(),
        Key::Transient,
        TunnelProfile::new(2, 2, 2, publish).unwrap(),
        Duration::from_secs(2),
    )
    .await
    .expect("sam session");
    let alpns = if publish {
        vec![alpn(RELAY_PROTOCOL)]
    } else {
        vec![]
    };
    Arc::new(I2pTransport::new(
        session,
        &UnassociatedKeypair::generate(),
        alpns,
    ))
}

fn bridge<E: Transport, T: Transport>(
    legs: RelayLegs<E, T>,
) -> Result<RelayService<E, T>, RelayError> {
    RelayService::bridge(
        POOL,
        vec![RelayTarget {
            id: TARGET,
            peer: id(8),
        }],
        legs,
        budget(),
        flow(),
        setup(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_with_a_leg_on_i2p_refuses_a_clearnet_leg_unless_its_owner_allows_it() {
    let fixture = SamFixture::start().await;
    let (entry, target) = (i2p(&fixture, true).await, i2p(&fixture, false).await);
    let iroh = Arc::new(
        IrohTransport::builder(identity(2).master_keypair())
            .loopback()
            .alpns(vec![alpn(RELAY_PROTOCOL)])
            .bind()
            .await
            .expect("bind iroh"),
    );
    // Each carrier reports what its peers learn of this host.
    assert_eq!(entry.carrier_context().resolution, Some(Resolution::Hidden));
    assert_eq!(
        iroh.carrier_context().resolution,
        Some(Resolution::NetworkAddress)
    );

    // I2P in and clearnet out, and clearnet in and I2P out: refused.
    assert!(matches!(
        bridge(RelayLegs::new(
            RelayLeg::native(Arc::clone(&entry)),
            RelayLeg::native(Arc::clone(&iroh))
        )),
        Err(RelayError::HiddenToAddress)
    ));
    assert!(matches!(
        bridge(RelayLegs::new(
            RelayLeg::native(Arc::clone(&iroh)),
            RelayLeg::native(Arc::clone(&target))
        )),
        Err(RelayError::HiddenToAddress)
    ));
    // Unless the owner allows it.
    for allowed in [
        bridge(
            RelayLegs::new(
                RelayLeg::native(Arc::clone(&entry)),
                RelayLeg::native(Arc::clone(&iroh)),
            )
            .allow_hidden_to_address(true),
        )
        .map(drop),
        bridge(
            RelayLegs::new(
                RelayLeg::native(Arc::clone(&iroh)),
                RelayLeg::native(Arc::clone(&target)),
            )
            .allow_hidden_to_address(true),
        )
        .map(drop),
    ] {
        assert!(allowed.is_ok(), "the owner's allowance builds the bridge");
    }
    // I2P to I2P is what the I2P-only relay always was, on two carriers or one.
    assert!(
        bridge(RelayLegs::new(
            RelayLeg::native(Arc::clone(&entry)),
            RelayLeg::native(Arc::clone(&target))
        ))
        .is_ok()
    );
    assert!(
        RelayService::new(
            POOL,
            vec![RelayTarget {
                id: TARGET,
                peer: id(8),
            }],
            Arc::clone(&entry),
            budget(),
            flow(),
            setup(),
        )
        .is_ok()
    );
    // A leg with no network at all shows no address either.
    let (memory, _) = MemoryTransport::pair(id(2), id(8));
    let memory = Arc::new(memory);
    assert!(
        bridge(RelayLegs::new(
            RelayLeg::native(Arc::clone(&entry)),
            RelayLeg::noise(memory, identity(2).master_keypair().clone()),
        ))
        .is_ok()
    );
    drop((entry, target, iroh));
    fixture.shutdown().await;
}

use std::time::Duration;

use murm_holder::{Dial, HolderTarget, Reach, ReplicationStatus, push, request_acks};
use transport::{PeerID, Transport};

use super::*;

pub const PATIENCE: Duration = Duration::from_secs(90);

pub async fn serve_once<T: Transport>(
    node: &murm_holder::HolderNode,
    transport: &T,
    noise: identity::Ed25519Keypair,
    alpn: transport::Alpn,
) {
    let served = async {
        let accepted = transport.accept(alpn.clone()).await.unwrap();
        murm_sync::sync_lane::SyncLane::new(alpn, 4, transport::security::SetupLimits::default())
            .serve_noise_accepted(&noise, accepted, |_| true, node.service())
            .await
    };
    let _ = tokio::time::timeout(PATIENCE, served).await;
}

pub async fn pushed_then_acknowledged(
    holder: &murm_holder::HolderNode,
    publisher: &Publisher,
    target: HolderTarget,
    dialer: &dyn Dial,
) {
    let mut replication = publisher.replication(vec![target.holder.to_bytes()]);
    let pending = matches!(replication.status(), ReplicationStatus::Pending { .. });
    assert!(pending);
    let chain = publisher
        .store
        .chain(&publisher.log())
        .await
        .unwrap()
        .unwrap();
    let rounds = push(&chain, publisher.log(), &[target], &[dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    let pending = matches!(replication.status(), ReplicationStatus::Pending { .. });
    assert!(pending);
    let rounds = request_acks(&mut replication, &[target], &[dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    assert_eq!(replication.status(), ReplicationStatus::Replicated);
    assert_eq!(
        holder.head(&publisher.log()).await.unwrap(),
        Some(publisher.head())
    );
}

pub fn target(holder: PeerID, peer: PeerID) -> HolderTarget {
    HolderTarget {
        holder,
        reach: Reach::Peer(peer),
    }
}

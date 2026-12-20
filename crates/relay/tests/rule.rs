mod support;

use std::sync::Arc;
use std::time::Duration;

use murm_relay::{
    RECIPIENT_PROTOCOL, RELAY_PROTOCOL, RelayChannel, RelayError, RelayLeg, RelayLegs,
    RelayRequest, RelayService, RelayTarget,
};
use notochord::RevocationLedger;
use tokio::io::DuplexStream;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use transport::memory::MemoryTransport;
use transport::security::PreparedStream;
use transport::{
    AcceptedSession, Alpn, IngressContext, OutboundSession, PeerID, Resolution, Transport,
    TransportError,
};

use support::*;

const ADA: u8 = 4;
const BO: u8 = 2;
const CYD: u8 = 8;

struct Reports {
    inner: MemoryTransport,
    carrier: Option<Resolution>,
    sessions: Option<Resolution>,
}

impl Reports {
    fn both(inner: MemoryTransport, value: Option<Resolution>) -> Arc<Self> {
        Self::split(inner, value, value)
    }

    fn split(
        inner: MemoryTransport,
        carrier: Option<Resolution>,
        sessions: Option<Resolution>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            carrier,
            sessions,
        })
    }
}

impl Transport for Reports {
    type Stream = DuplexStream;

    fn local_peer_id(&self) -> PeerID {
        self.inner.local_peer_id()
    }

    fn carrier_context(&self) -> IngressContext {
        IngressContext {
            resolution: self.carrier,
            ..self.inner.carrier_context()
        }
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<DuplexStream, TransportError> {
        self.inner.connect(peer, alpn).await
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<OutboundSession<DuplexStream>, TransportError> {
        let mut outbound = self.inner.connect_session(peer, alpn).await?;
        outbound.context.resolution = self.sessions;
        Ok(outbound)
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<DuplexStream>, TransportError> {
        let mut accepted = self.inner.accept(alpn).await?;
        accepted.ingress.resolution = self.sessions;
        Ok(accepted)
    }
}

fn noise<C: Transport>(carrier: &Arc<C>, seed: u8) -> RelayLeg<C> {
    RelayLeg::noise(Arc::clone(carrier), identity(seed).master_keypair().clone())
}

fn service(
    entry: &Arc<Reports>,
    target: &Arc<Reports>,
    allow: bool,
) -> Result<RelayService<Reports, Reports>, RelayError> {
    RelayService::bridge(
        POOL,
        vec![RelayTarget {
            id: TARGET,
            peer: id(CYD),
        }],
        RelayLegs::new(noise(entry, BO), noise(target, BO)).allow_hidden_to_address(allow),
        budget(),
        flow(),
        setup(),
    )
}

fn pairs() -> (
    (MemoryTransport, MemoryTransport),
    (MemoryTransport, MemoryTransport),
) {
    (
        MemoryTransport::pair(id(ADA), id(BO)),
        MemoryTransport::pair(id(BO), id(CYD)),
    )
}

#[test]
fn a_relay_builds_its_legs_only_where_the_rule_or_its_owner_allows() {
    use Resolution::{Hidden, MeshPseudonym, NetworkAddress};
    let values = [
        None,
        Some(NetworkAddress),
        Some(MeshPseudonym),
        Some(Hidden),
    ];
    let links = |entry: Option<Resolution>, target: Option<Resolution>| {
        let hides = |side: Option<Resolution>| side.is_none_or(|value| value == Hidden);
        let shows = |side: Option<Resolution>| side.is_none_or(|value| value == NetworkAddress);
        (hides(entry) && shows(target)) || (hides(target) && shows(entry))
    };
    for entry in values {
        for target in values {
            let ((_, bo_entry), (bo_target, _)) = pairs();
            let (entry_leg, target_leg) = (
                Reports::both(bo_entry, entry),
                Reports::both(bo_target, target),
            );
            let built = service(&entry_leg, &target_leg, false);
            if links(entry, target) {
                assert!(
                    matches!(built, Err(RelayError::HiddenToAddress)),
                    "{entry:?} to {target:?} is refused by default"
                );
            } else {
                assert!(built.is_ok(), "{entry:?} to {target:?} builds");
            }
            assert!(
                service(&entry_leg, &target_leg, true).is_ok(),
                "{entry:?} to {target:?} builds when the owner allows it"
            );
        }
    }
    let ((_, bo), _) = pairs();
    assert_eq!(bo.carrier_context().resolution, Some(Hidden));
    let ((_, bo), _) = pairs();
    let unknown = Reports::both(bo, None);
    assert!(
        service(&unknown, &unknown, false).is_err(),
        "two legs that report nothing are refused, even on one carrier"
    );
}

async fn one_flow(
    ada: &Arc<Reports>,
    service: Arc<RelayService<Reports, Reports>>,
    bo_entry: Arc<Reports>,
) -> Result<PreparedStream<DuplexStream>, RelayError> {
    let relay: JoinHandle<Result<(), RelayError>> = tokio::spawn(async move {
        let policy = policy(true);
        let provider = identity(BO);
        let ledger = RevocationLedger::default();
        let accepted = bo_entry.accept(alpn(RELAY_PROTOCOL)).await.unwrap();
        service
            .serve(
                accepted,
                admission(&policy, &ledger),
                credentials(&provider),
                |_, _| Some(grant()),
            )
            .await
    });
    let opened = RelayChannel::new(RELAY_PROTOCOL, 2, setup())
        .open_on(
            &noise(ada, ADA),
            id(BO),
            credentials(&identity(ADA)),
            RelayRequest {
                pool: POOL,
                target: TARGET,
            },
        )
        .await;
    match opened {
        Ok(stream) => Ok(stream),
        Err(_) => Err(relay
            .await
            .unwrap()
            .expect_err("the relay refused the flow")),
    }
}

#[tokio::test]
async fn a_flow_reads_the_entry_sessions_report_before_it_dials_the_target() {
    use Resolution::{Hidden, MeshPseudonym, NetworkAddress};
    let ((ada, bo_entry), (bo_target, cyd)) = pairs();
    let ada = Reports::both(ada, None);
    let bo_entry = Reports::split(bo_entry, Some(MeshPseudonym), Some(Hidden));
    let bo_target = Reports::both(bo_target, Some(NetworkAddress));
    let service = Arc::new(service(&bo_entry, &bo_target, false).expect("the carriers pass"));
    let served = one_flow(&ada, service, bo_entry).await;
    assert!(matches!(served, Err(RelayError::HiddenToAddress)));
    assert!(
        timeout(
            Duration::from_millis(200),
            cyd.accept(alpn(RECIPIENT_PROTOCOL))
        )
        .await
        .is_err(),
        "Bo never dialled Cyd"
    );
}

#[tokio::test]
async fn a_flow_reads_the_target_sessions_report_after_it_dials() {
    use Resolution::{Hidden, MeshPseudonym, NetworkAddress};
    let ((ada, bo_entry), (bo_target, cyd)) = pairs();
    let ada = Reports::both(ada, None);
    let bo_entry = Reports::both(bo_entry, Some(Hidden));
    let bo_target = Reports::split(bo_target, Some(MeshPseudonym), Some(NetworkAddress));
    let service = Arc::new(service(&bo_entry, &bo_target, false).expect("the carriers pass"));
    let cyd = Reports::both(cyd, None);
    let recipient = recipient(Arc::clone(&cyd));
    let served = one_flow(&ada, service, bo_entry).await;
    assert!(
        matches!(served, Err(RelayError::HiddenToAddress)),
        "Ada's route is refused before its ready frame"
    );
    timeout(Duration::from_secs(5), recipient)
        .await
        .expect("Cyd took Bo's session, and it ended")
        .unwrap();
}

#[tokio::test]
async fn the_owners_allowance_lets_the_same_flow_through() {
    use Resolution::{Hidden, MeshPseudonym, NetworkAddress};
    let ((ada, bo_entry), (bo_target, cyd)) = pairs();
    let ada = Reports::both(ada, None);
    let bo_entry = Reports::split(bo_entry, Some(MeshPseudonym), Some(Hidden));
    let bo_target = Reports::both(bo_target, Some(NetworkAddress));
    let service = Arc::new(service(&bo_entry, &bo_target, true).unwrap());
    let recipient = recipient(Reports::both(cyd, None));
    let opened = one_flow(&ada, service, bo_entry).await;
    let mut stream = inner_initiator(opened.expect("Ada's route is taken"), ADA, CYD).await;
    round_trip(&mut stream, b"through a leg its owner allowed").await;
    drop(stream);
    recipient.await.unwrap();
}

fn recipient(cyd: Arc<Reports>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let accepted = cyd.accept(alpn(RECIPIENT_PROTOCOL)).await.unwrap();
        let policy = policy(true);
        let ledger = RevocationLedger::default();
        let Ok((outer, _)) = RelayChannel::new(RECIPIENT_PROTOCOL, 2, setup())
            .accept_on(&noise(&cyd, CYD), accepted, admission(&policy, &ledger))
            .await
        else {
            return;
        };
        echo(outer, CYD, ADA).await;
    })
}

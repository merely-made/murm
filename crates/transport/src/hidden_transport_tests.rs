use std::sync::atomic::{AtomicUsize, Ordering};

use identity::UnassociatedKeypair;
use tokio::io::DuplexStream;

use super::*;

const ALPN: &str = "mere/hidden-test/v1";

/// A session whose every accept fails.
#[derive(Clone)]
struct Failing {
    answers_again: bool,
    asked: Arc<AtomicUsize>,
}

impl HiddenSession for Failing {
    type Address = ();
    type Stream = DuplexStream;
    type Error = &'static str;

    const CARRIER: &'static str = "failing";
    const TICKET_PREFIX: &'static str = "failing.";

    fn publishes(&self) -> bool {
        true
    }

    fn is_alive(&self) -> bool {
        true
    }

    fn answers_again(&self) -> bool {
        self.answers_again
    }

    fn local_address(&self) -> Result<String, Self::Error> {
        Err("no address")
    }

    fn parse_address(_: &str) -> Option<()> {
        None
    }

    async fn dial(&self, (): &()) -> Result<DuplexStream, Self::Error> {
        Err("no dialing")
    }

    async fn answer(&self) -> Result<DuplexStream, Self::Error> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Err("no stream")
    }
}

fn serve(answers_again: bool) -> (HiddenTransport<Failing>, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let session = Failing {
        answers_again,
        asked: asked.clone(),
    };
    let key = UnassociatedKeypair::generate();
    let transport = HiddenTransport::new(session, &key, vec![Alpn::new(ALPN)]);
    (transport, asked)
}

#[tokio::test]
async fn a_session_that_cannot_answer_again_ends_accepting_at_once() {
    let (transport, asked) = serve(false);
    let ended = timeout(Duration::from_secs(5), transport.accept(Alpn::new(ALPN))).await;
    assert!(matches!(ended, Ok(Err(TransportError::Closed))));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failing_accepts_on_a_live_session_slow_down() {
    let (transport, asked) = serve(true);
    let waiting = timeout(
        Duration::from_millis(1200),
        transport.accept(Alpn::new(ALPN)),
    );
    assert!(
        waiting.await.is_err(),
        "the session is alive, so accept waits"
    );
    let asked = asked.load(Ordering::SeqCst);
    assert!((2..=5).contains(&asked), "{asked} accepts in 1.2 s");
}

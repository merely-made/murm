```rust
use transport::security::{NativeChannelFacts, NativeSecured};
fn evidence<S: NativeSecured>(stream: &S) -> Option<NativeChannelFacts> {
    stream.native_channel_facts().ok()
}
```

```compile_fail
use transport::PeerID;
use transport::security::NativeChannelFacts;
fn forge(peer: PeerID) -> NativeChannelFacts {
    NativeChannelFacts {
        profile: b"forged",
        version: 1,
        initiator: peer,
        responder: peer,
        protocol: transport::Alpn::new("murm/sync/v1"),
        binding: [0; 32],
        local_is_initiator: true,
    }
}
```

```compile_fail
use transport::security::{NativeChannelFacts, NativeSecured};
use transport::TransportError;
struct Plain;
impl NativeSecured for Plain {
    fn native_channel_facts(&self) -> Result<NativeChannelFacts, TransportError> {
        Err(TransportError::Closed)
    }
}
```

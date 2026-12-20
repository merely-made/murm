```rust
use comms::Comms;
async fn demo() {
let comms = Comms::new();
let inbox = comms.inbox().await;
assert!(inbox.conversations.is_empty());
assert!(inbox.failures.is_empty());
}
```

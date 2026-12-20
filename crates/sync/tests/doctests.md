```compile_fail
use std::sync::Arc;
fn host(carrier: Arc<transport::memory::MemoryTransport>) -> murm_sync::SpaceHost {
    murm_sync::SpaceHost::native(carrier)
}
```

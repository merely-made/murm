```rust
# #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
# {
use webrtc_carrier::native::{CarrierConfig, DEDICATED_DRIVER_STACK_BYTES,
    DEDICATED_SCTP_WINDOW_BYTES, DriverPlacement};
let config = CarrierConfig::dedicated(
    DEDICATED_DRIVER_STACK_BYTES,
    DEDICATED_SCTP_WINDOW_BYTES,
);
assert_eq!(
    config.placement,
    DriverPlacement::DedicatedThread { stack_bytes: DEDICATED_DRIVER_STACK_BYTES },
);
# }
```

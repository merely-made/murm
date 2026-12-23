# Murm

Murm is the experimental peer networking layer of the Merely stack: carriers,
endpoint admission, sync sessions, release-log resolution, stream relays, and
conversations. It was split from the `native/` workspace of
[Retinue](https://github.com/merely-made/retinue) on 2026-11-25 with source
history, crate names, and licenses preserved.

## Workspace

| Package | Path | Role |
| --- | --- | --- |
| `mere-transport` | [`crates/transport`](crates/transport) | Peer carriers and endpoint admission: iroh QUIC by default, with opt-in WebRTC, I2P, and Reticulum |
| `murm-overlay` | [`crates/overlay`](crates/overlay) | p2panda address book, discovery, gossip, mDNS, and log sync over a host-bound endpoint (MIT OR Apache-2.0) |
| `murm-sync` | [`crates/sync`](crates/sync) | Shared peer sync sessions over injected endpoints and domain-validated operation stores |
| `murm-webrtc` | [`crates/webrtc-carrier`](crates/webrtc-carrier) | Wasm-clean WebRTC carrier core with optional browser and native adapters |
| `murm-i2p` | [`crates/murm-i2p`](crates/murm-i2p) | Embedded emissary I2P router handing out a local SAMv3 bridge |
| `murm-tor` | [crates/murm-tor](crates/murm-tor) | An embedded arti Tor client: onion services that carry Murm sessions or answer plain HTTP. A build that uses it needs the `tor-dirmgr` patch in [Cargo.toml](Cargo.toml). |
| `murm-resolve` | [`crates/resolve`](crates/resolve) | Resolves `knot://` release-log addresses to verified edition chains over enabled carriers |
| `murm-holder` | [`crates/holder`](crates/holder) | Acquires and retains verified release-log editions, custody acknowledgements, and pool selections; can take logs the owner's own devices bring, within a size limit |
| `murm-relay` | [`crates/relay`](crates/relay) | Bounded stream relays over admitted iroh or I2P-only carriers |
| `mere-comms` | [`crates/comms`](crates/comms) | Portable conversation model with opt-in Misfin and LXMF adapters |
| `murm-ocapn` | [`crates/ocapn`](crates/ocapn) | Bounded two-party CapTP sessions over admitted ordered streams |
| `retained-repair` | [`crates/retained-repair`](crates/retained-repair) | Standalone workspace: bounded incremental RaptorQ production and authenticated collection |
| `transport-conformance` | [`testing/transport-conformance`](testing/transport-conformance) | Standalone workspace: standards-vector and carrier-composition probes |

## Where it sits

Murm consumes `p2mere-*` from crates.io, `stickleback` from
[Eidetic](https://github.com/merely-made/eidetic), and `retinue` and `truchman`
from [Retinue](https://github.com/merely-made/retinue), while owning the host's
iroh endpoint binding. Architecture and active plans live in
[`design_docs/DOC_README.md`](design_docs/DOC_README.md) and
[`design_docs/2026-12-01_murm_under_p2mere_plan.md`](design_docs/2026-12-01_murm_under_p2mere_plan.md).

## Build and check

Builds on stable Rust (`rust-toolchain.toml`, MSRV 1.97.1). `Cargo.lock` is
untracked; inspect recorded resolutions via `house resolved show <commit>`.

```sh
cargo test --workspace --lib
cargo test --manifest-path crates/retained-repair/Cargo.toml
```

Enable commit hooks with `prek install` and run `prek run --all-files`.

## License

MPL-2.0 ([`LICENSE`](LICENSE)); `murm-overlay` retains MIT OR Apache-2.0.

---

*This readme is periodically refreshed with an automated workflow. I edit as needed but take it with a grain of salt!*

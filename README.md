# Murm: peer carriers, sessions and conversations

Murm is the peer layer of the Merely stack: carriers, sessions, admission,
release-log carriage and conversations. It was cut from the `native/`
workspace of [merely-made/retinue](https://github.com/merely-made/retinue) on
2026-11-25, with that directory's history. Crate names, package identities,
APIs and licences are unchanged.

| Package | Source | What it is |
| --- | --- | --- |
| `mere-transport` | [crates/transport](crates/transport) | Peer carriers and endpoint admission: iroh QUIC by default, with opt-in WebRTC, I2P and Reticulum. |
| `murm-overlay` | [crates/overlay](crates/overlay) | p2panda's address book, discovery, gossip, mDNS and log sync, mounted on an endpoint the host binds. MIT OR Apache-2.0. |
| `murm-sync` | [crates/sync](crates/sync) | Shared peer sync sessions over injected endpoints and domain-validated operation stores. |
| `murm-webrtc` | [crates/webrtc-carrier](crates/webrtc-carrier) | Wasm-clean WebRTC carrier core with optional browser and native adapters. |
| `murm-i2p` | [crates/murm-i2p](crates/murm-i2p) | An embedded emissary I2P router for Murm hosts, handing out its SAMv3 bridge. |
| `murm-resolve` | [crates/resolve](crates/resolve) | Resolves a `knot://` release-log address to a verified edition chain, and reads the content an edition names, over any enabled carrier. |
| `murm-holder` | [crates/holder](crates/holder) | Release-log holders: keep verified editions and, within a size limit per log, the pages they name; serve both, acknowledge custody, select pools. |
| `murm-relay` | [crates/relay](crates/relay) | Bounded application stream relays over admitted carriers, native iroh and, with feature `i2p`, I2P-only; with the `Admission` and `Credentials` they take. |
| `mere-comms` | [crates/comms](crates/comms) | The portable comms model, with opt-in Misfin and LXMF adapters. |
| `murm-ocapn` | [crates/ocapn](crates/ocapn) | Bounded two-party CapTP sessions on already admitted ordered streams. |
| `retained-repair` | [crates/retained-repair](crates/retained-repair) | Host-side bounded incremental RaptorQ production and authenticated collection. Its own workspace. |
| `transport-conformance` | [testing/transport-conformance](testing/transport-conformance) | Standards-vector and bounded transport-composition probes. Its own workspace. |

## Where it sits

Murm takes the replication layer from crates.io (`p2mere-*`) and Stickleback
from Eidetic, and owns the iroh endpoint: p2panda's overlay runs on it from
`murm-overlay`. Its Reticulum and I2P carriers take `retinue` and `truchman`
from [merely-made/retinue](https://github.com/merely-made/retinue). Retinue's
[repository layers plan](https://github.com/merely-made/retinue/blob/main/design_docs/2026-11-25_repository_layers_plan.md)
records the split and what is still open.

The plans that govern this code are still in Retinue's `design_docs`:
[transport consolidation](https://github.com/merely-made/retinue/blob/main/design_docs/2026-10-28_transport_consolidation_plan.md)
and
[secure sessions and live interaction](https://github.com/merely-made/retinue/blob/main/design_docs/2026-10-29_secure_sessions_and_live_interaction_plan.md).
The plan for Murm owning the endpoint is
[Murm under p2mere](design_docs/2026-12-01_murm_under_p2mere_plan.md).

## Building

Development uses Rust 1.99.1; the declared MSRV is 1.97.1.

```sh
cargo test --workspace --lib
```

`retained-repair` and `transport-conformance` build from their own manifests.

## Licence

MPL-2.0; see [LICENSE](LICENSE).

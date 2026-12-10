# Layer map: receipts

Canonical plan: [Layer map](../../2026-12-09_layer_map_plan.md).

## 2026-12-10: step 1, Relay crate

Commits: murm `1012677` (plan: two choices), `a5618e8` (the move); gemot `0bb0923` (relay pools on `murm-relay`).

Host: Linux container, 4 cores, rustc and cargo 1.100.1. No IPv6 in the kernel (`/proc/sys/net/ipv6` absent). No `Cargo.lock` tracked or committed.

Baselines: murm `c1a4dc8` extracted with `git archive` to a scratch tree; gemot `c278d10` in its working tree.

gemot was built against a local Murm tree, never against Murm's `main`, with one `--config patch.'https://github.com/merely-made/murm.git'.<package>.path="<tree>/crates/<dir>"` per Murm package: `murm-sync`, `mere-transport`, `murm`, `murm-overlay`, `murm-resolve`, `murm-holder`, `murm-i2p`, `mere-comms`, `murm-webrtc`, `murm-ocapn`, and `murm-relay` once it existed. `cargo metadata --all-features` showed every Murm package in gemot's graph from the local path: `mere-transport`, `murm`, `murm-overlay`, `murm-sync`, and after the move `murm-relay`.

### Murm

| Command | Baseline `c1a4dc8` | After `a5618e8` |
| --- | --- | --- |
| `cargo test -p murm --features relay,relay-i2p relay` | 6 passed (given) | feature gone |
| `cargo test -p murm --features relay,relay-i2p,session-lane --no-fail-fast` (after: `--features session-lane`) | lib 72 passed, 5 failed, 1 ignored; `tests/session_lane.rs` 6 passed, 3 failed | lib 66 passed, 5 failed, 1 ignored; `tests/session_lane.rs` 6 passed, 3 failed |
| `cargo test -p murm-relay` | | 6 passed |
| `cargo test -p murm-relay --features i2p` | | 6 passed |
| `cargo check -p murm --features relay`, `--features relay-i2p` | | refused: no such feature |
| `cargo check -p murm` | | ok |
| `cargo clippy --workspace --all-targets` | exit 0, 347 warning lines | exit 0, 348; none in `crates/relay` |
| `cargo clippy -p murm-relay --features i2p --all-targets` | | no warning in `murm-relay` |
| `house line-ceiling` on every tracked `.rs` | | exit 0 |
| `house convergence` | | `bans ok`, exit 0 |

The murm lib drops from 72 to 66 because the six relay tests moved to `murm-relay`. The same eight fail before and after, each at an iroh bind, `Backend("endpoint: Failed to bind sockets")`: `gossip_sync::tests::{synced_cabal_subscribe_emits_a_locally_sent_post, two_murm_peers_catch_up_over_logsync, two_murm_peers_converge_over_gossip}`, `tests::drop_carriage::{protected_drop_has_one_identity_and_import_across_carriers, segmented_protected_drop_across_carriers}`, and `session_lane`'s `p2panda::{a_scoped_endpoint_key_is_admitted_by_bound_channel_proof, a_scoped_endpoint_key_is_refused_under_the_strict_policy, authenticated_member_reaches_murm_over_real_iroh}`.

Clippy's one extra warning is `too_many_lines` at `crates/transport/src/noise/tests.rs:100`, compiled now that `murm-relay` turns on `transport/notochord` in the workspace build. `cargo test -p mere-transport --lib --features noise,notochord`: 84 passed, 24 failed, every failure an iroh bind (blobs, `iroh_transport`, `iroh_carrier`, and `noise_over_an_iroh_stream_layers_a_second_identity`).

The six files of `relay/` moved unchanged (`git diff -M`, before the doc fix); then `budget.rs` and `session.rs` gained six `# Errors` doc sections. Those and the crate root are the only edits to moved code. `house convergence` needed `cargo-deny`, installed for it (0.22.3).

### gemot

| Command | Baseline `c278d10` on murm `c1a4dc8` | After `0bb0923` on murm `a5618e8` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib --example relay-pool --no-run` | builds | builds |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay` | 23 passed, 5 failed, 3 ignored | not used (see below) |
| the same, `-- --test-threads=1` | 25 passed, 3 failed, 3 ignored | 25 passed, 3 failed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |
| `cargo build -p gemot --features relay-pool-runner --example relay-pool` | | builds |
| `cargo check -p gemot --features relay-pool-native --all-targets`; `cargo check -p gemot --all-targets` | | ok; ok |
| `cargo test -p commons-spine --no-run` (cabal fixtures, step 2) | | builds |
| `cargo clippy -p gemot --features relay-pool-runner --all-targets` | | exit 0; no warning on a changed line |
| `house line-ceiling` on every tracked `.rs` | | exit 0 |
| `house convergence` (baseline with `--repo gemot`: the extracted tree has no origin) | exit 0 | exit 0 |

The three ignored are the live public-I2P tests, which need routers. The three that fail serially fail the same way before and after:

- `host::scoped_operator_endpoints_replicate_existing_encrypted_pool_records`: iroh bind, `host.rs:464`.
- `native::native_two_workers_encrypted_forwarding_failover_and_live_withdrawal`: iroh bind, `native.rs:100`.
- `native::processes::native_processes_keep_pool_identity_across_worker_loss_and_revocation`: its child process binds through the same helper (`native.rs:91-100`); the parent reads `bounded child response: Disconnected`.

Under the parallel runner on the baseline, `i2p::scenario::scripted_sam_two_workers_keep_privacy_profile_and_fail_closed` also timed out (`Elapsed` at its 15 s bound) and `host::worker_shutdown_drains_a_stalled_secure_setup` failed with `Unavailable`. Alone they pass, in 13.79 s and 2.00 s. Every count above for after is serial.

`house convergence` resolves gemot's manifests as committed, and gemot names Murm by git `main`. The Murm patch above was put in a temporary `~/.cargo/config.toml` for those two runs and removed after.

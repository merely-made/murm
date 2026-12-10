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

## 2026-12-10: step 2, Cable

Commits, in push order: gemot `5410f54` (commons' chat tests protect drops with a fixture of their own); isocosm `f6bf5d1` (campaign secret audiences take their values directly); murm `4d05cfd` (plan: three choices), `2f2d2cc` (the deletion), then this plan's landing commit.

Host: as for step 1. No `Cargo.lock` tracked or committed in any of the three; each repository's ignored local lock was used as found, except that gemot's held dramatis at two revisions (`cc18493f`, `f9a74506`), which made `house convergence` fail on the untouched tree too, and was set to one with `cargo update -p castellan-client --precise cc18493f…`.

Baselines: murm `28fe83c` (Murm's `main`) in its working tree before any change, and extracted with `git archive` to a scratch tree; gemot `0bb0923` and isocosm `c5b802b` in their working trees, both resolving Murm from `main` at `28fe83c`. Dependents were checked against the new tree with one `--config patch.'https://github.com/merely-made/murm.git'.<package>.path=...` per Murm package (`murm-sync`, `mere-transport`, `murm-overlay`, `murm-resolve`, `murm-holder`, `murm-i2p`, `mere-comms`, `murm-webrtc`, `murm-ocapn`, `murm-relay`), and `cargo metadata --all-features` showed every Murm package in each graph from the local path and no `murm` package.

### Murm

| Command | Baseline `28fe83c` | After `2f2d2cc` |
| --- | --- | --- |
| `cargo test -p murm --features session-lane --no-fail-fast` | lib 66 passed, 5 failed, 1 ignored; `tests/session_lane.rs` 6 passed, 3 failed | crate gone |
| `cargo test -p mere-comms --features murm-adapter,misfin-adapter,test-support` (after: `--all-features`) | 38 passed; doc 1 passed | 32 passed; doc 1 passed |
| `cargo check -p mere-comms --features murm-adapter` | | refused: no such feature |
| `cargo test -p mere-transport --lib --features reticulum,noise,notochord,test-identity --no-fail-fast` | 91 passed, 24 failed | 91 passed, 24 failed, the same tests |
| `cargo test -p mere-transport --doc --features reticulum,noise,notochord,test-identity` | 3 ignored | 3 ignored |
| `cargo check -p mere-transport -p murm-sync -p mere-comms -p murm-relay --all-features --all-targets` | | ok |
| `cargo clippy --workspace --all-targets` | exit 0, 348 warnings | exit 0, 272 warnings |
| `house line-ceiling` on every tracked file | | exit 0 |
| `house convergence`; `--manifest crates/retained-repair/Cargo.toml` | | `bans ok`, exit 0; exit 0 |

The six `mere-comms` tests that went are `murm_adapter::tests::*`; the other 32 pass under the same names, those that used `ProtocolKind::Murm` now on `CommonsChat`. The 81 `crates/murm` tests went with the crate. The 24 transport failures are each an iroh bind (`Failed to bind sockets`, 24 times in the log). Clippy's 76 fewer warnings are all from `crates/murm`; every other file has the count it had. `cargo fmt --all -- --check` reports the same five files before and after, none of them a changed hunk.

### gemot

| Command | Baseline `0bb0923` on murm `28fe83c` | After `5410f54` on murm `28fe83c` | After `5410f54` on the new tree |
| --- | --- | --- | --- |
| `cargo test -p commons-spine --no-fail-fast` | 66 passed, 2 failed; doc 1 ignored | 66 passed, 2 failed | 66 passed, 2 failed |
| `cargo check --workspace --all-targets --features gemot/relay-pool-runner,gemot/work-host` | | | ok |
| `cargo clippy --all-targets` (the hook) | exit 0, 336 warnings | exit 0, 336 warnings | |
| `house line-ceiling` on every tracked file | | exit 0 | |
| `house convergence`; `--manifest crates/site-host/Cargo.toml`; `--manifest crates/site-model/Cargo.toml` | exit 0 after the lock fix above | exit 0; exit 0; exit 0 | |

`identical_signed_ciphertext_survives_native_drop_and_reticulum_tcp`, the test that held the cabal fixtures, passes in all three columns. The two that fail bind iroh endpoints: `chat::tests::exchange::two_members_converge_over_real_logsync` and `tests::convergence::two_partitioned_members_converge_on_one_container`.

### isocosm

`prek` is not installed here; the hooks were run by hand.

| Command | Baseline `c5b802b` | After `f6bf5d1` on murm `28fe83c` | After on the new tree |
| --- | --- | --- | --- |
| `cargo check --workspace --all-features --all-targets` | exit 101: 3 errors in `isonetry` `family_network/invited.rs` | the same 3 | the same 3 |
| `cargo check --workspace --exclude isocosm-genet --all-targets --features` every feature but `isonetry/family-net` | ok | ok | ok |
| `cargo test -p isonetry --features campaign-murm --lib campaign_secrets` | 2 passed | 2 passed | 2 passed |
| `cargo clippy -p isonetry --features campaign-murm --all-targets` | exit 0, 397 warnings | exit 0, 397 warnings | |
| `house line-ceiling` on the changed files; `house decisions check` | | exit 0; exit 0 | |
| `house convergence` for the root, `eponym`, `mesocosm`, `shared/wing-integration` | | exit 0 each | |
| `house patches --check --family-dir /tmp/rev` | exit 0 | exit 0 | |

The three errors are `no field salt on &InvitationTerms` (`invited.rs:39`, `:50`) and `Invitation::hello` wanting an `InvitationParty` (`:108`), against graphshell `8e7640e`. The clippy hook (`cargo clippy --all-targets` on the root) builds `isocosm-genet` and so fails the same way; it was run on `isonetry` instead. The three clippy warnings in `campaign_secrets.rs` are `missing_errors_doc` on `capture`, `validate` and `verify_current`, present before. `house resolved record`, the post-commit hook that writes a git note, was not run.

### turnstone, graphshell, retinue

Fresh `--depth 1` clones of `main`: turnstone `0730a2b`, graphshell `141ceff`, retinue `b1c47b3`. Baseline resolves Murm from `main` at `28fe83c`; after patches every Murm package to the new tree.

| Command | Baseline | After |
| --- | --- | --- |
| turnstone: `cargo check -p graphshell --no-default-features --features workspace-editor --lib` | ok | ok |
| turnstone: `cargo check -p graphshell --features workspace-editor --lib` | ok | ok |
| turnstone: the same with `--tests --keep-going` | exit 101: lib test (`FormeWorkspace`, `field_inspection/tests.rs:279`), test `dr_c_pending` (`from_djinn`) | the same two |
| graphshell (`host/`): `cargo check -p mere-moot --all-targets --features commons-chat --keep-going` | exit 101: test `conversation`, example `commons_practice_peer` (`Arc<dyn IdentityProvider>` expected) | the same two |
| graphshell: `cargo check -p mere-moot --lib --features commons-chat,presentation` | ok | ok |
| graphshell: `cargo test -p mere-moot --lib --features commons-chat` | 25 passed | 25 passed |
| retinue: `cargo check -p signalman --features comms --lib --tests` | ok | ok |

`mere-comms` was compiled in every row, from git before and from the local tree after. No full build of either workspace was attempted.

The container's disk quota is about 70 GB. Four repositories' build directories filled it once during this step; gemot's and isocosm's were deleted and rebuilt as needed.

isocosm's commit was made as `155ec8e` on `c5b802b` and rebased onto isocosm `69abdc2` before its push, which made it `f6bf5d1`; `cargo check -p isonetry --features campaign-murm --all-targets` passes there. Murm commit `2f2d2cc`'s message names the earlier hash.

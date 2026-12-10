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

## 2026-12-10: step 3, Noise

Commits: murm `adbd834` (plan: six choices), `f0f89de` (the change), then this plan's landing commit. No other repository changed.

Host: as for steps 1 and 2. No `Cargo.lock` tracked or committed; the ignored local locks were used as found, and transport-conformance's was regenerated by Cargo for its new dev-dependencies.

Wire details were taken from libp2p's specs at `master` on 2026-12-10: `noise/README.md` (r5, 2022-12-07) for the suite, framing, payload schema, signed string and roles; `peer-ids/peer-ids.md` (r2) for the `PublicKey` message, Ed25519 data and its test vector. libp2p-noise 0.47.0's source (crates.io) was read for what its implementation does where the spec is silent: empty prologue, an empty first message enforced.

Baselines: murm `7469295` in its working tree before any change, and extracted with `git archive` to a scratch tree for gemot, conformance and `cargo deny`. gemot `5410f54` in its working tree, against each Murm tree with one `--config patch.'https://github.com/merely-made/murm.git'.<package>.path=...` per Murm package (`murm-sync`, `mere-transport`, `murm-overlay`, `murm-resolve`, `murm-holder`, `murm-i2p`, `mere-comms`, `murm-webrtc`, `murm-ocapn`, `murm-relay`); `cargo metadata --all-features` showed the four in gemot's graph (`mere-transport`, `murm-overlay`, `murm-relay`, `murm-sync`) from the local path both times.

### Murm

| Command | Baseline `7469295` | After `f0f89de` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 96 passed, 24 failed; `both_ways` 0 passed, 1 failed, 1 ignored; `notochord` 3 passed; `unassociated_key` 1 passed, 2 failed; `seed_residue` panics at an iroh bind; doc 3 ignored | lib 101 passed, 24 failed; the rest the same |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 24 passed, 18 failed, 1 ignored; `carrier_facts` 1/1; `group_key` 0/1; `live_sync` 2/1; `space_converge` 2/3; `space_gate` 10/1; `space_join` 3/0; `stream_sync` 10/0; `sync_lane` 6/2 (passed/failed); `seed_residue` panics at an iroh bind | the same |
| `cargo test -p murm-relay --features i2p` | 6 passed | 6 passed |
| `cargo test -p murm-holder --features reticulum` | `holder` 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | `resolve` 8 passed, 1 failed | the same |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | does not compile (`tokio::net`) | 53 passed |
| `cargo clippy --workspace --all-targets` | exit 0, 272 warnings | exit 0, 259 warnings |
| `cargo clippy -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity,directory --all-targets` | | no warning in `noise.rs`, `noise/`, `i2p_transport.rs` or `notochord.rs`; `security.rs`'s nine `missing_errors_doc` as before |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0 |
| `house convergence` | | `bans ok`, exit 0 |
| `cargo deny --workspace --all-features check licenses` | 1 error, `mock_instant` 0.6.1 `0BSD` | the same one |
| `git grep -niE blake2 -- ':!design_docs'` | | nothing |
| `cargo fmt --all -- --check` | | five files, none changed in this step (step 2 listed five) |

The failing tests are the same 55 names before and after (a sorted diff of the `FAILED` lines is empty), and every one is an iroh bind: `Failed to bind sockets` appears 29 times in transport's log and 29 in murm-sync's, before and after, and once in murm-resolve's (`p2panda_reader_finds_a_topic_tagged_holder`). The Notochord done-condition's two tests pass: `secure_admission_binding_preserves_carrier_and_binds_real_noise_facts` and `verified_facts_share_role_order_protocol_and_fresh_handshake_hash`. All 14 tests in `security/tests.rs` pass. Over the new wire, murm-sync's `a_line_converges_over_i2p`, `i2p_peers_trade_operations_written_after_the_session_opened`, `a_line_converges_over_reticulum`, `reticulum_peers_converge_through_the_gate`, `noise_over_loopback_tcp_converges_from_an_explicit_address` and `an_out_of_policy_operation_is_declined_over_noise` pass, as does murm-holder's `noise_tcp_holder_acquires_and_acknowledges`.

The transport lib's 96 to 101: `noise/keys.rs`'s five tests went with the file; eight in `noise/payload/tests.rs` and two in `noise/tests.rs` (`each_session_makes_a_fresh_static_key`, `a_first_message_with_a_payload_is_refused`) came. Four of the eight rewrite keys.rs's proof tests for the payload; the fifth keys.rs test, which pinned the static key's derivation, became `each_session_makes_a_fresh_static_key`. Clippy's 13 fewer warnings are `noise.rs`'s 12 `missing_errors_doc` and the admission test's `too_many_lines`.

### transport-conformance

| Command | Baseline `7469295` | After `f0f89de` |
| --- | --- | --- |
| `cargo test` | lib 10 passed; bin 0; doc 0 | lib 10 passed; `noise_libp2p` 3 passed; bin 0; doc 0 |
| `cargo run -- --list` | exit 0 | exit 0, 9 cases; `metadata.toml` unchanged |
| `cargo clippy --all-targets` | | no warning in `tests/noise_libp2p.rs` |
| `cargo deny --all-features --manifest-path testing/transport-conformance/Cargo.toml check licenses bans`, from the repository root | `bans ok, licenses ok` | `bans ok, licenses ok` |
| `house convergence --manifest testing/transport-conformance/Cargo.toml` | exit 0 | exit 0 |

`noise_libp2p`'s three: `the_suite_is_libp2ps`, `libp2p_noise_dials_murms_responder_and_data_crosses_both_ways`, `murms_initiator_dials_libp2p_noise_and_data_crosses_both_ways`. As a check that the test can fail, the signed string's colon was changed to a semicolon in `payload.rs` and the two handshake tests failed, libp2p-noise refusing Murm's signature in both roles; the change was reverted before the commit.

### gemot

| Command | Baseline: gemot `5410f54` on murm `7469295` | After: on murm `f0f89de` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 25 passed, 3 failed, 3 ignored | 25 passed, 3 failed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |

The three that fail are those of steps 1 and 2, each at an iroh bind (`Failed to bind sockets` twice in each log); the three ignored need public I2P routers. The scripted SAM bridge tests, which run Noise on the I2P path, pass after: `i2p::scenario::scripted_sam_two_workers_keep_privacy_profile_and_fail_closed` and `host::worker_shutdown_drains_a_stalled_secure_setup`.

The disk filled once during the after run of murm-sync. `target/build/debug/incremental` in Murm (9.8 GB) and in gemot (2.8 GB) were deleted, and the runs were repeated from the start with `CARGO_INCREMENTAL=0`; the counts above are from the repeat.

## 2026-12-10: step 4, Mux

Commits: murm `47c120a` (plan: seven choices), `9f2fc46` (the change), then this plan's landing commit. No other repository changed.

Host: as for steps 1 to 3, with rustc 1.100.1. No `Cargo.lock` tracked or committed; the ignored local lock took yamux 0.14.1 and tokio-util's `compat` when Cargo resolved them.

yamux was read at 0.14.1's source on crates.io (`src/lib.rs`, `src/connection.rs`, `src/connection/stream.rs`, `src/connection/stream/flow_control.rs`, `src/frame/io.rs`), not from memory of an older API.

Baselines: murm `db80e32` extracted with `git archive` to one scratch tree with its own target directory, the local lock copied in, every Murm command run there with `CARGO_INCREMENTAL=0`. gemot `5410f54` in its working tree, against each Murm tree with one `--config patch.'https://github.com/merely-made/murm.git'.<package>.path=...` per Murm package (`murm-sync`, `mere-transport`, `murm-overlay`, `murm-resolve`, `murm-holder`, `murm-i2p`, `mere-comms`, `murm-webrtc`, `murm-ocapn`, `murm-relay`); `cargo metadata --all-features` showed the four in gemot's graph (`mere-transport`, `murm-overlay`, `murm-relay`, `murm-sync`) from the local path both times. The scratch tree and its target directory were deleted afterwards.

### Murm

| Command | Baseline `db80e32` | After `9f2fc46` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 101 passed, 24 failed; `both_ways` 0 passed, 1 failed, 1 ignored; `notochord` 3 passed; `unassociated_key` 1 passed, 2 failed; `seed_residue` panics at an iroh bind; doc 3 ignored | lib 108 passed, 24 failed; the rest the same |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 24 passed, 18 failed, 1 ignored; `carrier_facts` 1/1; `group_key` 0/1; `live_sync` 2/1; `space_converge` 2/3; `space_gate` 10/1; `space_join` 3/0; `stream_sync` 10/0; `sync_lane` 6/2 (passed/failed); `seed_residue` panics at an iroh bind | the same |
| `cargo test -p murm-relay --features i2p` | 6 passed | 6 passed |
| `cargo test -p murm-holder --features reticulum` | `holder` 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | `resolve` 8 passed, 1 failed | the same |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | 53 passed | 52 passed |
| `cargo check -p mere-transport --no-default-features --features <f> --all-targets`, for `mux`, `noise` and `i2p-transport` | | no warning |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings; the same count in every file |
| `cargo clippy -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity,directory --all-targets`, and with `--no-default-features --features mux` | | no warning in `mux.rs`, `mux/`, `noise.rs`, `noise/`, `i2p_transport.rs` or its tests |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0 |
| `house convergence` | | `bans ok`, exit 0 |
| `cargo deny --workspace --all-features check licenses bans` | `bans ok`; licences 1 error, `mock_instant` 0.6.1 `0BSD` | the same; yamux and its dependencies pass |
| `cargo fmt --all -- --check` | six files | five files, none changed in this step; `noise/tests.rs`'s import order is now as rustfmt has it |

The failing tests are the same 55 names before and after (a sorted diff of the `FAILED` lines is empty), and every one is an iroh bind: `Failed to bind sockets` appears 29 times in transport's log and 29 in murm-sync's, before and after, and once in murm-resolve's. Over the mux, murm-sync's `a_line_converges_over_i2p` and `i2p_peers_trade_operations_written_after_the_session_opened` pass, three runs each; so do the Noise-over-TCP lanes (`noise_over_loopback_tcp_converges_from_an_explicit_address`, `an_out_of_policy_operation_is_declined_over_noise`, murm-holder's `noise_tcp_holder_acquires_and_acknowledges`), which do not use the mux (Findings).

The transport lib's 101 to 108: seven in `mux/tests.rs` and one in `i2p_transport_tests.rs` came, and `noise/tests.rs`'s `a_listener_hands_out_the_alpn_it_was_asked_for` went, rewritten as `each_stream_goes_to_its_protocols_queue_and_an_unserved_one_is_reset`. That test was in the `noise`-only run, which is the 53 to 52. The new tests:

| Test | Shows |
| --- | --- |
| `i2p_transport::tests::several_alpns_share_one_sam_stream_and_one_handshake` | Mux done-condition 1: streams on two ALPNs, three in all, over one SAM stream (the fixture counts one stream connect) and one setup on each side, every stream with one handshake hash; accepted and outbound facts per stream as before |
| `mux::tests::several_alpns_share_one_tcp_connection_and_one_handshake` | done-condition 2, for `NoiseListener`: one TCP connection set up on each side, one handshake hash; accepted facts as before |
| `mux::tests::setup_budgets_count_connections_not_streams` | done-condition 3: with one setup lease, a silent TCP connection holds it, the next is dropped unread, and after the silent one's deadline one connection carries six streams on one lease (accept gate: 2 established, 1 admitted, 1 timed out, 1 refused at capacity) |
| `mux::tests::each_stream_goes_to_its_protocols_queue_and_an_unserved_one_is_reset` | routing by queue in place of the parked list; a stream on an unserved protocol reads as reset and the connection still serves |
| `mux::tests::racing_connects_to_one_address_make_one_connection` | three concurrent connects, one dial |
| `mux::tests::an_idle_connection_closes_and_the_next_connect_dials_again` | a live stream holds the connection past its idle time; idle, it closes and the next connect dials |
| `mux::tests::hosts_that_dial_each_other_keep_the_connection_the_smaller_peer_dialled` | two connections across directions, and both sides then open on the one the smaller `PeerID` dialled |
| `mux::tests::a_full_connection_refuses_the_next_open_and_stays_up` | over a pipe at the `Constrained` settings: 24 streams open, the 25th is refused by Murm, and the connection takes a stream again once one goes |

The new tests ran six times in a row with no failure. As a check that the done-condition tests can fail, `Mux::reuse` was made to ignore the live connection: the I2P test then counted 3 SAM stream connects and the TCP test 3 setups on each side, and both failed; the change was reverted before the commit.

### transport-conformance

| Command | Baseline: step 3's after (`f0f89de`; no code change to `db80e32`) | After `9f2fc46` |
| --- | --- | --- |
| `cargo test` | lib 10 passed; `noise_libp2p` 3 passed; bin 0; doc 0 | the same |
| `cargo run -- --list` | exit 0 | exit 0 |
| `cargo deny --all-features --manifest-path testing/transport-conformance/Cargo.toml check licenses bans`, from the repository root | `bans ok, licenses ok` | `bans ok, licenses ok` |
| `house convergence --manifest testing/transport-conformance/Cargo.toml` | exit 0 | exit 0 |

The conformance workspace takes `noise` alone, so it builds no yamux.

### gemot

| Command | Baseline: gemot `5410f54` on murm `db80e32` | After: on murm `9f2fc46` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 25 passed, 3 failed, 3 ignored | 25 passed, 3 failed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |

The three that fail are those of steps 1 to 3, the same names, each at an iroh bind (`Failed to bind sockets` twice in each log); the three ignored need public I2P routers. The scripted SAM tests pass after: `i2p::scenario::scripted_sam_two_workers_keep_privacy_profile_and_fail_closed` and `host::worker_shutdown_drains_a_stalled_secure_setup`. yamux is not in gemot's graph.

Not run: graphshell's `mere-cli` and knot-editor were not built. graphshell calls `I2pTransport::new` with the signature kept, and knot-editor `secure_initiator_with_facts` and `secure_responder_with_facts`, which did not change.

## 2026-12-10: IPv4 alone where the host has no IPv6

Not a step of the plan (Findings, *Mine, to be judged*). Host: as for steps 1 to 4, a container whose kernel has no IPv6 (`socket(AF_INET6)` gives `Address family not supported by protocol`), 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. Baseline is step 4's after, murm `9f2fc46` (no code change to `c4bbc0c`), from step 4's tables above.

### Murm

| Command | Baseline | After |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 108 passed, 24 failed; `both_ways` 0 passed, 1 failed, 1 ignored; `notochord` 3 passed; `unassociated_key` 1 passed, 2 failed; `seed_residue` panics at an iroh bind | lib 132 passed; `both_ways` 1 passed, 1 ignored; `notochord` 3 passed; `unassociated_key` 3 passed; `seed_residue` passes in this run (see below) |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 24 passed, 18 failed, 1 ignored; `carrier_facts` 1/1; `group_key` 0/1; `live_sync` 2/1; `space_converge` 2/3; `space_gate` 10/1; `space_join` 3/0; `stream_sync` 10/0; `sync_lane` 6/2 (passed/failed); `seed_residue` panics at an iroh bind | lib 41 passed, 1 failed, 1 ignored; `carrier_facts` 2/0; `group_key` 1/0; `live_sync` 3/0; `space_converge` 5/0; `space_gate` 11/0; `space_join` 3/0; `stream_sync` 10/0; `sync_lane` 8/0; `seed_residue` passes |
| `cargo test -p murm-overlay --no-fail-fast` | not run before | lib 36 passed, 1 ignored; 1 passed; 5 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | 8 passed, 1 failed | 9 passed |
| `cargo test -p murm-holder --features reticulum` | 8 passed | 8 passed |
| `cargo test -p murm-relay --features i2p` | 6 passed | 6 passed |
| `cargo clippy --workspace --all-targets` | | no new warning in the six files touched; `builder.rs`'s one `missing_errors_doc` as before |
| `house line-ceiling` on every tracked `.rs` | | exit 0 |
| `house convergence` | | `bans ok` |

murm-sync's one failure is `overlay::tests::live_rule::both_sides_dialling_at_once_stays_connected_while_the_link_delivers`: `iroh's path never read a delivering link dead in 48 pairs: this run proves nothing`. Each of the 48 pairs printed `connected throughout 7s`.

`bind_port_tests`' two tests that counted both address families now expect IPv6 exactly where `BindIps::LOOPBACK.v6_available()` says the host has it; they pass here on one family.

### seed_residue, mere-transport

The test binary was run as a process many times on each of three builds. A process fails when a freed 3,216-byte block holds the seed in all five of its transport runs.

| Build | Processes | Failed | The 3,216-byte block in a process's five transport runs |
| --- | --- | --- | --- |
| The IPv6 bind call taken out of `KeyedBind::start` and of the test's baselines (nothing of the change) | 12 | 3 | 0 to 5 |
| The change as landed: `bind_addr_with_opts` with its options built in the call | 8 | 1 | 0 to 5 |
| The options built in a `let` before the builder statement (not landed) | 1 | 1 | 5 |

Every process's baseline runs read `[256, 4232, 10776]` and its transport runs `[4232, 10776]` with or without `3216`.

### gemot

| Command | Baseline: gemot `5410f54` on murm `9f2fc46` | After: on the working tree |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 25 passed, 3 failed, 3 ignored | 28 passed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |

`cargo metadata --all-features` showed `mere-transport`, `murm-overlay`, `murm-relay` and `murm-sync` from the local path. The three that failed before each bound an iroh endpoint; among them is `native_two_workers_encrypted_forwarding_failover_and_live_withdrawal`, the one test that runs the relay over a carrier (Findings, step 1).

Not run: isocosm, turnstone, graphshell and knot-editor were not built against the change. None names `BindIps`' fields; graphshell passes `BindIps::WILDCARD` and `BindIps::LOOPBACK`.

## 2026-12-10: step 5, Once

Commits: murm `a78a190` (plan: five choices), `0c12e6a` (plan: a reused stream id is refused), `c04e676` (the change), then this plan's landing commit. No other repository changed.

Host: as for steps 1 to 4, a container whose kernel has no IPv6, 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. No `Cargo.lock` tracked or committed; no dependency was added. yamux was read at 0.14.1's source on crates.io (`src/connection.rs`, `src/connection/stream.rs`, `src/frame.rs`, `src/frame/header.rs`).

Baselines: murm `c11644a` (no code change to `a78a190`) in the working tree, every Murm command below run by one script before and after. gemot `5410f54` in its working tree, against each Murm tree with one `--config patch` per Murm package as in step 4; `cargo metadata --all-features` showed `mere-transport`, `murm-overlay`, `murm-relay` and `murm-sync` from the local path.

### Murm

| Command | Baseline `c11644a` | After `c04e676` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 132 passed; `both_ways` 1 passed, 1 ignored; `notochord` 3 passed; `unassociated_key` 3 passed; `seed_residue` passes in this run; doc 3 ignored | lib 139 passed; `both_ways`, `notochord` and `unassociated_key` the same; `seed_residue` fails in this run (below); doc 1 passed, 3 ignored, and 2 compile-fail passed |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 41 passed, 1 failed, 1 ignored; `carrier_facts` 2; `group_key` 1; `live_sync` 3; `space_converge` 5; `space_gate` 11; `space_join` 3; `stream_sync` 10; `sync_lane` 8 (all passed); `seed_residue` passes; doc 0 | the same, but `space_converge` 6 passed and doc 1 compile-fail passed |
| `cargo test -p murm-overlay --no-fail-fast` | lib 36 passed, 1 ignored; 1 passed; 5 passed | the same |
| `cargo test -p murm-relay --features i2p` | 6 passed | 6 passed |
| `cargo test -p murm-holder --features reticulum` | 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | 9 passed | 9 passed |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | 52 passed | 52 passed |
| `cargo check --workspace --all-features --all-targets` | | exit 0 |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings, at the same files in the same counts |
| `cargo clippy -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --all-targets`, and with `--features i2p-transport` and `--no-default-features --features noise` | | no warning in `mux/ids.rs`, `mux/ids/`, `mux/native.rs`, `mux/native/`, `mux/connection.rs`, `mux/stream.rs`, `security/native.rs` or `noise/facts.rs`; `security.rs` and `iroh_carrier/native_security.rs` show only the warnings the workspace run shows there before and after |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0 |
| `house convergence`, and with `--manifest crates/retained-repair/Cargo.toml` | | `bans ok`, exit 0; exit 0 with no output |
| `cargo fmt --all -- --check` | | four files, none touched in this step |

murm-sync's one failure is `overlay::tests::live_rule::both_sides_dialling_at_once_stays_connected_while_the_link_delivers`, before and after: its control never came, as in the receipts above. A sorted diff of the `FAILED` lines is empty for every command but mere-transport's, where after adds `seed residue: FAILED iroh transport: the transport's own blocks {(false, 3216)}`.

The new tests:

| Test | Shows |
| --- | --- |
| `space_converge::a_line_converges_over_i2p` | done-condition 1: three `SpaceHost::native` hosts on `I2pTransport` converge on prior history and on an operation relayed through Bo, with one connection setup on each side of each link (Bo's accept gate 2 established and 2 admitted, each dialler's dial gate 1 and 1) |
| `space_converge::a_carrier_that_proves_no_peer_cannot_take_the_native_path` | done-condition 2, at compile time: `ReticulumTransport` and `MemoryTransport` do not meet `SpaceHost::native`'s bound, `I2pTransport` and `IrohTransport` do, and Reticulum's carrier builds a `SpaceHost::noise`; `a_line_converges_over_reticulum` still converges through Noise |
| doc test on `SpaceHost::native` (`space/host.rs:188`) | done-condition 2: `SpaceHost::native` on a `MemoryTransport` does not compile (E0277, `DuplexStream: NativeSecured`) |
| `mux::native::tests::a_streams_native_facts_bind_its_connections_handshake_hash_and_the_stream` | done-condition 3: on both ends of three streams of one connection, two opened by its dialler and one by its acceptor, the binding is SHA-256 over the profile, the connection's handshake hash, the stream id and the protocol, spelled out apart from the code; the opener is the initiator; another connection's first stream has the same id and another binding; the gate admits each stream on its facts and refuses a wrong protocol or peer; Notochord takes the binding as the secure channel's hash under `MUX_STREAM_PROFILE`, the carrier's initiator equals the secure initiator, and a hello signed for one stream verifies on it and not on another of the connection |
| two compile-fail doc tests in `security/native.rs` | a caller can neither build `NativeChannelFacts` (E0451) nor implement `NativeSecured` (E0277, `Plain: Sealed`) |
| `mux::ids::tests::a_reused_stream_id_is_refused_and_out_of_order_ids_are_not` | a peer writing yamux frames by hand over a real Noise connection opens 3, then 1, and both reach the queue; once both ends are done with 1, a stream under 1 is reset and never queued, and 5 is taken next |
| five unit tests in `mux::ids::tests` | ids taken once in order and out of order, a range split from its middle, the other side's ids and 0 refused, the smallest unseen ids forgotten past the cap, and a jump to `u32::MAX` keeping only the cap |

The mux tests ran five times in a row and `space_converge` three, with no failure. As checks that the tests can fail: with the driver's id check taken out, the reused-id test fails, its id not reset within 5 s; and naming `I2pTransport` or `IrohTransport` in `space_converge`'s probe fails to build (E0283). Both were reverted before the commit. The compile-fail doc tests' errors were read with `--nocapture`.

### seed_residue, mere-transport

The test binary of each build was copied out and the two were run alternately, as processes, from `crates/transport`. A process fails when the freed 3,216-byte block holds the seed in all five of its transport runs; every failure below is that block.

| Build | Processes, alternate runs | Failed | Through `cargo test`, in a row | Failed |
| --- | --- | --- | --- | --- |
| `c11644a` | 35 | 13 | 8 | 2 |
| `c04e676` | 35 | 18 | 8, and the full run | 4, and the full run |

### gemot

| Command | Baseline: gemot `5410f54` on murm `c11644a` | After: on murm `c04e676` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 28 passed, 3 ignored | 28 passed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |

yamux is not in gemot's graph, and gemot names none of the items whose bounds widened.

Not run: turnstone, graphshell, knot-editor and isocosm were not built against the step. They were read at the `/tmp/rev` reference clones (Findings), not refreshed.

## 2026-12-10: step 6, Legs

Commits: murm `5c62265` (plan: the design), `ef638fe` (the lane split, no behaviour change), `5081248` (the change), then this plan's landing commit. No other repository changed.

Host: as for steps 1 to 5, a container whose kernel has no IPv6, 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. No `Cargo.lock` tracked or committed; no dependency was added.

Baselines: murm `c7ffe45` in the working tree, every Murm command below run by one script before and after (`after5` and `after6`). gemot `5410f54` in its working tree, against each Murm tree with one `--config patch` per Murm package as in step 4; `cargo metadata --all-features` showed `mere-transport`, `murm-overlay`, `murm-relay` and `murm-sync` from the local path.

### Murm

| Command | Baseline `c7ffe45` | After `5081248` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 139 passed; `both_ways` 1 passed, 1 ignored; `notochord` 3 passed; `unassociated_key` 3 passed; `seed_residue` fails in this run; doc 1 passed, 3 ignored, 2 compile-fail passed | the same, but `seed_residue` passes in this run |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 41 passed, 1 failed, 1 ignored; `carrier_facts` 2; `group_key` 1; `live_sync` 3; `space_converge` 6; `space_gate` 11; `space_join` 3; `stream_sync` 10; `sync_lane` 8 (all passed); `seed_residue` passes; doc 1 compile-fail passed | lib 44 passed, 1 failed, 1 ignored; `space_converge` 7 passed; `space_legs` 4 passed; the rest the same |
| the same, at the lane split `ef638fe` | | the same as the baseline |
| `cargo test -p murm-overlay --no-fail-fast` | lib 36 passed, 1 ignored; 1 passed; 5 passed | the same |
| `cargo test -p murm-relay --features i2p` | 6 passed | 6 passed |
| `cargo test -p murm-holder --features reticulum` | 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | 9 passed | 9 passed |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | 52 passed | 52 passed |
| `cargo check --workspace --all-features --all-targets` | | exit 0 |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings, at the same files in the same counts; the same at `ef638fe` |
| `cargo clippy -p murm-sync --features reticulum,i2p --all-targets`, `cargo clippy -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --all-targets` | | no warning in `space/host.rs`, `space/leg.rs`, `space/preference.rs`, `space/lane.rs`, `space/lane/`, `tests/space_legs.rs`, `memory.rs`, `reticulum_transport/routes.rs` or the new lines of `transport.rs` and `reticulum_transport.rs` |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0, at `ef638fe` and `5081248` |
| `house convergence` | | `bans ok`, exit 0 |
| `cargo fmt --all -- --check` | | four files, none touched in this step |

murm-sync's one failure is `overlay::tests::live_rule::both_sides_dialling_at_once_stays_connected_while_the_link_delivers`, before and after. A sorted diff of the `FAILED` lines is empty for every command but mere-transport's, where the baseline has `seed_residue` failing on the 3,216-byte block and after has it passing; this step touched neither the iroh carrier nor that test.

The new tests:

| Test | Shows |
| --- | --- |
| `space_converge::a_line_converges_over_iroh_then_both_then_reticulum` | done-condition 2: Ada on iroh alone, Bo one host on iroh and Reticulum over TCP, Cyd on Reticulum alone converge on prior history and on an operation Ada publishes, which reaches Cyd only through Bo; done-condition 1, accepting on each carrier |
| `space_legs::a_host_given_two_keys_refuses_to_build` | a host given two Noise keys, or a native carrier and a Noise key that differ, refuses to build with `KeysDiffer`; a Noise carrier bound to another key builds when the key it proves matches; no carrier is `NoCarrier` |
| `space_legs::a_host_dials_each_peer_on_a_carrier_that_holds_a_route_to_it` | done-condition 1, dialing: Bo on both carriers dials Ada on iroh and Cyd on Reticulum, the only carrier each is on; Bo's Reticulum, which its preference ranks first, says it holds no route to Ada, so the space forms well inside Reticulum's 60 s connect timeout |
| `space_legs::a_doubly_reachable_peer_holds_one_session_on_the_carrier_the_preference_picks` | done-condition 3: Ada reaches Bo on both carriers; under the default both ends hold one session, on Reticulum (reported unmetered), and an operation crosses it live; after `set_preference(FastestFirst)` the next space's one session is on iroh (reported broadband), and the first stays on Reticulum |
| `space_legs::peers_that_dial_each_other_on_two_carriers_keep_one_session` | done-condition 3 with the tie-break: Ada (the smaller id) picks Reticulum, Bo picks iroh, both dial; past the redial interval each end holds one session, on Reticulum, and a live operation crosses it |
| three unit tests in `space::preference::tests` | the two orders, an unknown fact between the known ones, a carrier with no route last, ties in the owner's order |

`space_legs` and `space_converge` ran six times in a row, and the mutual-dial test four more times with the smaller id on Reticulum, with no failure. As checks that the tests can fail: with `holds_route` ignored by the host, the route test fails, Bo's dial to Ada waiting 60.1 s on Reticulum (it waited 10.1 s, the default setup deadline, before Bo's Reticulum was made to report itself narrowband, so the test now uses that); with the preference ignored and the owner's order used, the preference test fails at its first session's carrier. Both were reverted before the commit.

### gemot

| Command | Baseline: gemot `5410f54` on murm `c7ffe45` | After: on murm `5081248` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 28 passed, 3 ignored | 28 passed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |
| `cargo check --workspace --all-targets` | | exit 0 |

Not run: turnstone, graphshell, knot-editor and isocosm were not built against the step. They were read at the `/tmp/rev` reference clones (Findings), not refreshed.

## 2026-12-10: step 7, Relay

Commits: murm `264dbb2` (plan: the design), `bf651a7` (a carrier per relay leg, and the bridge), `7e277ee` (the fact and the rule), then this plan's landing commit. No other repository changed.

Host: as for steps 1 to 6, a container whose kernel has no IPv6, 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. No `Cargo.lock` tracked or committed; no dependency was added. `murm-relay` gained two features for its carrier tests, `reticulum` and `i2p-transport`, and `mere-transport` with `test-identity` as a dev-dependency.

Baselines: murm `59564d4`, whose code is step 6's `5081248` (the commits between are documents), from step 6's after run (`after6`), by the same script (`after7`). gemot `5410f54` in its working tree, against each Murm tree with one `--config patch` per Murm package as in step 4; `cargo metadata --all-features` showed `mere-transport`, `murm-overlay`, `murm-relay` and `murm-sync` from the local path.

### Murm

| Command | Baseline `59564d4` | After `7e277ee` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 139 passed; `both_ways` 1 passed, 1 ignored; `notochord` 3 passed; `unassociated_key` 3 passed; `seed_residue` passes in this run; doc 1 passed, 3 ignored, 2 compile-fail passed | lib 140 passed; `seed_residue` fails in this run (below); the rest the same |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 44 passed, 1 failed, 1 ignored; `carrier_facts` 2; `group_key` 1; `live_sync` 3; `space_converge` 7; `space_gate` 11; `space_join` 3; `space_legs` 4; `stream_sync` 10; `sync_lane` 8 (all passed); `seed_residue` passes; doc 1 compile-fail passed | the same |
| `cargo test -p murm-overlay --no-fail-fast` | lib 36 passed, 1 ignored; 1 passed; 5 passed | the same |
| `cargo test -p murm-relay --features i2p` | 6 passed | lib 7 passed; `rule` 4 passed; `bridge` and `i2p_rule` 0, behind their features |
| `cargo test -p murm-relay --features reticulum,i2p-transport` | | lib 7 passed; `bridge` 1 passed (0.47 s); `i2p_rule` 1 passed; `rule` 4 passed |
| `cargo test -p murm-holder --features reticulum` | 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | 9 passed | 9 passed |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | 52 passed | 53 passed |
| `cargo check --workspace --all-features --all-targets` | | exit 0 |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings, at the same files in the same counts; the same at `bf651a7` |
| `cargo clippy -p murm-relay --features reticulum,i2p-transport --all-targets`, `cargo clippy -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --all-targets` | | no warning in `crates/relay`, `crates/holder`, `accepted.rs` or `i2p_transport.rs`; in `reticulum_transport.rs` and its builder only the three warnings they show before the change, at shifted lines |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0, at `bf651a7` and `7e277ee` |
| `house convergence`, and with `--manifest crates/retained-repair/Cargo.toml` | | `bans ok`, exit 0; exit 0 |
| `cargo fmt --all -- --check` | | the same four files as before; `transport/src/lib.rs`'s difference is its module order, which predates the step, and the one line the step added there is formatted |

murm-sync's one failure is `overlay::tests::live_rule::both_sides_dialling_at_once_stays_connected_while_the_link_delivers`, before and after. A sorted diff of the `FAILED` lines is empty for every command but mere-transport's, where after has `seed_residue` failing on the 3,216-byte block.

### seed_residue, mere-transport

Run six times in a row through `cargo test --test seed_residue` with the full run's features, on each tree; every failure is the 3,216-byte block.

| Tree | Runs | Failed |
| --- | --- | --- |
| `crates/transport` at `59564d4` | 6 | 3 |
| `crates/transport` at `7e277ee` | 6 | 3, and the full run |

The new tests:

| Test | Shows |
| --- | --- |
| `bridge::a_live_stream_bridges_an_iroh_host_and_a_reticulum_host_through_one_holding_both` | done-condition 1: Ada on iroh alone opens a route through Bo, one host on iroh and Reticulum over TCP with one key, to Cyd on Reticulum alone; Bo's relay takes Ada on iroh's proof and dials Cyd with Noise inside the link; Cyd admits Bo, its carrier proving no peer; Ada and Cyd run Noise end to end and 3,031 bytes go each way; the flow ends cleanly when both sides close, and the budget's slots and setups return to zero |
| `i2p_rule::a_relay_with_a_leg_on_i2p_refuses_a_clearnet_leg_unless_its_owner_allows_it` | done-condition 2: two `I2pTransport`s on the scripted SAM bridge report `Hidden` and an iroh carrier `NetworkAddress`; I2P in and iroh out, and iroh in and I2P out, refuse to build (`HiddenToAddress`), and build with the owner's allowance; I2P to I2P builds on two carriers and on one (`RelayService::new`), and I2P beside an in-process leg builds |
| `rule::a_relay_builds_its_legs_only_where_the_rule_or_its_owner_allows` | done-condition 3: for every pair of the four values a leg's carrier can report, `bridge` refuses exactly the pairs some value of each unknown could make `Hidden` beside `NetworkAddress`, and builds every pair with the allowance; the memory carrier reports `Hidden` |
| `rule::a_flow_reads_the_entry_sessions_report_before_it_dials_the_target` | done-condition 3, per flow: a carrier that reports `MeshPseudonym` but whose session reports `Hidden`, beside a target leg that reports `NetworkAddress`, builds; its flow is refused before the target is dialled, and the target sees no session |
| `rule::a_flow_reads_the_target_sessions_report_after_it_dials` | done-condition 3, per flow: a target carrier that reports `MeshPseudonym` and whose session reports `NetworkAddress`, beside an entry leg that reports `Hidden`, builds; the flow dials the target and is refused before its ready frame |
| `rule::the_owners_allowance_lets_the_same_flow_through` | the first per-flow case with `allow_hidden_to_address(true)` carries a stream end to end over Noise legs on both sides |
| `leg::tests::a_hidden_leg_does_not_bridge_to_an_address_and_unknown_passes_as_neither` | the rule over all sixteen pairs, against what the unknowns could be, and its symmetry |
| `accepted::tests::each_context_reports_what_the_other_side_learns_or_nothing`, and assertions added to `reticulum_transport::tests` and `i2p_transport_tests` | done-condition 3, per carrier: iroh and Noise over TCP `NetworkAddress`, memory and in-process `Hidden`, WebRTC, bare and a Reticulum record no value; Reticulum over TCP `NetworkAddress` on `carrier_context()`, the outbound session and the accepted one, Reticulum on packet interfaces alone `MeshPseudonym`; I2P `Hidden` on `carrier_context()` and every session |

Every relay test ran five more times in a row with no failure. As checks that the tests can fail: with Bo's Reticulum leg given another key, the bridge test fails at Cyd's admission (`Unauthorized`) and Ada's open (`Setup`); with the per-flow check before the dial taken out, the entry-session test fails; with the check after the dial taken out, the target-session test fails. Each was reverted before the commit.

### gemot

| Command | Baseline: gemot `5410f54` on murm `59564d4` | After: on murm `7e277ee` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 28 passed, 3 ignored | 28 passed, 3 ignored; the same at `bf651a7` |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed; the same at `bf651a7` |
| `cargo check --workspace --all-targets` | exit 0 | exit 0 |
| `cargo check --workspace --all-targets --all-features` | | exit 0 |

A first form of `bf651a7`, with `RelayChannel::open` generic over its carrier, failed gemot's relay tests to build at `crates/gemot/src/moot/relay/tests/native/processes.rs:263-265` (Findings); the committed form keeps iroh's types there.

Not run: turnstone, graphshell, knot-editor and isocosm were not built against the step. They were read at the `/tmp/rev` reference clones (Findings), not refreshed.

## 2026-12-10: step 9, Radio keys

Commits: murm `63a998e` (plan: the design), `ed9ebf6` (a carrier graphs share, and the graph frame), `4db4f91` (the setting per graph on Reticulum), then this plan's landing commit. No other repository changed; retinue did not change.

Host: as for steps 1 to 7, a container whose kernel has no IPv6, 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. No `Cargo.lock` tracked or committed; no dependency was added. `murm-sync` gained one test target, `space_radio`, behind its `reticulum` feature.

Baselines: murm `da81d42`, whose code is step 7's `7e277ee` (the commit between is documents), from step 7's after run (`after7`), by the same script (`after9`). gemot `5410f54` in its working tree, against each Murm tree with one `--config patch` per Murm package as in step 4; `cargo metadata --all-features` showed `mere-transport`, `murm-overlay`, `murm-relay` and `murm-sync` from the local path.

### Murm

| Command | Baseline `da81d42` | After `4db4f91` |
| --- | --- | --- |
| `cargo test -p mere-transport --features reticulum,noise,notochord,i2p-transport,test-identity --no-fail-fast` | lib 140 passed; `both_ways` 1 passed, 1 ignored; `notochord` 3 passed; `unassociated_key` 3 passed; `seed_residue` fails in this run; doc 1 passed, 3 ignored, 2 compile-fail passed | the same, but `seed_residue` passes in this run |
| `cargo test -p murm-sync --features reticulum,i2p --no-fail-fast` | lib 44 passed, 1 failed, 1 ignored; `carrier_facts` 2; `group_key` 1; `live_sync` 3; `space_converge` 7; `space_gate` 11; `space_join` 3; `space_legs` 4; `stream_sync` 10; `sync_lane` 8 (all passed); `seed_residue` passes; doc 1 compile-fail passed | lib 48 passed, 1 failed, 1 ignored; `space_radio` 3 passed; the rest the same |
| `cargo test -p murm-overlay --no-fail-fast` | lib 36 passed, 1 ignored; 1 passed; 5 passed | the same |
| `cargo test -p murm-relay --features i2p` | lib 7 passed; `rule` 4 passed | the same |
| `cargo test -p murm-relay --features reticulum,i2p-transport` | lib 7 passed; `bridge` 1; `i2p_rule` 1; `rule` 4 | the same |
| `cargo test -p murm-holder --features reticulum` | 8 passed | 8 passed |
| `cargo test -p murm-resolve --features reticulum,p2panda --no-fail-fast` | 9 passed | 9 passed |
| `cargo test -p mere-transport --no-default-features --features noise --lib` | 53 passed | 53 passed |
| `cargo check --workspace --all-features --all-targets` | | exit 0 |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings, at the same files in the same counts; the same at `ed9ebf6` |
| `cargo clippy -p murm-sync --features reticulum,i2p --all-targets` | | no warning in `space/shared.rs`, `space/radio.rs`, `space/leg.rs`, `space/host.rs`, `sync_lane.rs`, `sync_lane/spaces.rs`, `tests/space_radio.rs` or `tests/support/radio.rs` |
| `cargo doc -p murm-sync --features reticulum --no-deps` | | no warning at the new docs |
| `house line-ceiling` on every tracked and new `.rs` | | exit 0, at `ed9ebf6` and `4db4f91` |
| `house convergence`, and with `--manifest crates/retained-repair/Cargo.toml` | | `bans ok`, exit 0; exit 0 |
| `cargo fmt --all -- --check` | | the same four files as before, none touched in this step |

murm-sync's one failure is `overlay::tests::live_rule::both_sides_dialling_at_once_stays_connected_while_the_link_delivers`, before and after. A sorted diff of the `FAILED` lines shows only murm-sync's lib count line, and for mere-transport the baseline's `seed_residue` failure on the 3,216-byte block, which this run passes; this step touched neither the iroh carrier nor that test.

The new tests:

| Test | Shows |
| --- | --- |
| `space_radio::two_graphs_share_one_carrier_and_each_admits_only_its_own_members` | done-condition 1: Dev holds graphs A and B on one `ReticulumTransport` over TCP, bound by `builder_for` to an unassociated key whose id is neither graph's key, through one `SharedCarrier`; a second host claiming A's name is `GraphNameTaken` and one with no name `NoGraphName`; Ada (A's member) and Bo (B's member) dial the one alias and converge on their own graph, each session proving that graph's listed key; Bo dialling A under A's name, on A's topic, is refused at A's door, holds no session and receives none of A's operations; B's door refuses no one |
| `space_radio::a_peer_of_one_graph_is_shown_nothing_that_names_the_other` | done-condition 2: a bare retinue observer on the hub hears only the alias's destination from Dev's identity, its app data empty, and none derived from either graph's key; a 32-byte frame naming no graph, on Dev's alias and on an alias that serves no graph, is closed with nothing written back within 5 s; a Noise dial that names no graph is refused; Ada's session proves A's key, and her directory holds A's carrier key and not B's |
| `space_radio::a_setting_per_graph_picks_its_own_endpoint_or_the_shared_alias` | done-condition 3: graph A with a TCP server of its own picks `Own` unset, B with no interface of its own picks `SharedAlias`, C with one but set to `SharedAlias` takes the alias; `SharedAlias` with no alias fails to bind; A's leg is its own endpoint under A's key, B's and C's the alias; Ada reaches A on A's interface alone and Bo reaches B through the alias, and neither holds a route to the other's endpoint |
| `space::shared::tests::a_graphs_frame_is_its_name_hashed_under_the_domain` | the frame is BLAKE3 of the domain and the name, differs from the name, and two names give two frames |
| three unit tests in `space::radio::tests` | unset, the setting is `Own` where the graph has an interface or a packet interface of its own, else `SharedAlias`; set, it holds whatever the interfaces; it reads and writes as `own` and `shared_alias` |

`space_radio` ran five more times in a row with no failure, each run 4.3 to 4.6 s. As checks that the tests can fail: with the dispatcher ignoring the frame, done-condition 1's test fails, and done-condition 2's probe fails once it waits 5 s (with a 20 s wait it passed, the stream being closed by the 10 s setup deadline first, so the probe now waits less than that deadline; DOC_README, working principles); with the dial never sending the frame, all three tests fail; with the dial always sending it, the setting test fails at the graph on its own endpoint; with the `Own` bind not given the graph's interfaces, the setting test fails at Ada's TCP client, which finds no server on A's port. Each was reverted before the commit.

### gemot

| Command | Baseline: gemot `5410f54` on murm `da81d42` | After: on murm `4db4f91` |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 28 passed, 3 ignored | 28 passed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |
| `cargo check --workspace --all-targets` | exit 0 | exit 0 |

Not run: turnstone, graphshell, knot-editor and isocosm were not built against the step. They were read at the `/tmp/rev` reference clones (Findings), not refreshed. No real radio was used; Reticulum ran over TCP on loopback.

## 2026-12-10: step 10, Reading key

Commits: murm `29ed53a` (plan: the look, as Findings), then this plan's landing commit. No code changed, in Murm or in any other repository, so no test, clippy or line-ceiling run was taken; the step 9 baseline (`after9`) stands for `ca42c72`.

Read at murm `ca42c72`, and at the `/tmp/rev` reference clones refreshed on 2026-12-10: graphshell `4322447`, turnstone `8ccd71b`, gemot `5410f54`, knot-editor `d0e6069`, mere `651a513`, isocosm `f6bf5d1`, dramatis `614375d`. Nothing was built outside Murm.

Who outside Murm names its readers and servers, by `grep -rln <name> --include=*.rs --include=Cargo.toml graphshell turnstone gemot knot-editor mere isocosm`, outside `target/`:

| Name | Files |
| --- | --- |
| `P2pandaAdapter`, `TransportAdapter`, `NoiseTcpAdapter`, `reticulum_adapter` | 0 |
| `AnnouncedPeers`, `public_space_alpn`, `key_alpn` | 0 |
| `murm_holder`, `murm-holder`, `HolderNode` | 0 |
| `murm_resolve`, `murm-resolve` | 4, all in gemot's `crates/site-host`: `Cargo.toml`, `src/lib.rs`, `src/release_address.rs`, `tests/release_address.rs` |

Where each host binds its endpoints, by `grep -rn "builder_for\|builder_from_seed_ref\|IrohTransport::builder(\|IrohOverlay::builder\|OverlayHost::bind\|UnassociatedKeypair"` in each clone, each hit outside tests read to its key's source (Findings).

## 2026-12-10: step 8, LXMF

Commits: murm `455d49d` (plan: the design), `1c252fc` (`deny.toml`: a clarify entry for outrider, alone, which Mark has not ruled on), `7c7c6d8` (the adapter, its tests, the stock example and script), then this plan's landing commit. The design and this record are on `main`. `1c252fc` and `7c7c6d8` sit on the branch `held/lxmf-adapter` until question 9 is ruled. No other repository changed; retinue did not change, and no oracle pin moved or was added.

Host: as for steps 1 to 7, a container whose kernel has no IPv6, 4 cores, rustc 1.100.1, `CARGO_INCREMENTAL=0`. No `Cargo.lock` tracked or committed. `mere-comms` gained three optional dependencies behind `lxmf-adapter`: `outrider` 0.3.0 from retinue's `main` by git (resolved at `89ebbc0`, the checkout Murm's `retinue` resolves to), `retinue` from the workspace, and tokio. Its dev tokio gained `rt-multi-thread` and `time`. It gained one test target, `lxmf_outrider`, and one example, `lxmf_stock`, both behind the feature.

Baselines: murm `314eecb`, whose code is step 9's `4db4f91` (the commits between are documents), run before the change. gemot `5410f54` in its working tree, against the Murm tree with one `--config patch` per Murm package as in step 4.

The step was built by an agent that a restart of the build host's session cut off after its third commit. The review that followed ran every Murm row below and the stock round trip again on the committed tree, and the After column is those runs. The baseline rows for `mere-comms`, stock runs 1 to 4 and the gemot rows are the agent's, read from its logs; its gemot run was written within a minute of its last commit.

### Murm

| Command | Baseline `314eecb` | After `7c7c6d8` |
| --- | --- | --- |
| `cargo test -p mere-comms` | lib 28 passed; doc 1 passed | the same |
| `cargo test -p mere-comms --features misfin-adapter` | lib 32 passed; doc 1 passed | the same |
| `cargo test -p mere-comms --features misfin-adapter,test-support` | | lib 32 passed; doc 1 passed |
| `cargo test -p mere-comms --features lxmf-adapter` | no such feature | lib 36 passed; `lxmf_outrider` 4 passed; doc 1 passed |
| `cargo test -p mere-comms --all-features` | lib 32 passed; doc 1 passed | lib 40 passed; `lxmf_outrider` 4 passed; doc 1 passed |
| `cargo check --workspace --all-features --all-targets` | | exit 0 |
| `cargo clippy --workspace --all-targets` | exit 0, 259 warnings | exit 0, 259 warnings |
| `cargo clippy -p mere-comms --all-targets` | | 3 warnings, at `comms.rs:170,183,194`, a file the step did not touch |
| `cargo clippy -p mere-comms --features lxmf-adapter --all-targets` | | the same 3; none in `lxmf_adapter.rs`, the files under `lxmf_adapter/`, `tests/lxmf_outrider.rs` or `examples/lxmf_stock.rs` |
| `house line-ceiling` on every tracked `.rs` | | exit 0; the largest new file is `lxmf_adapter/outrider_carrier.rs`, 399 lines |
| `house convergence` | | `bans ok`, exit 0 |
| `cargo deny --workspace --all-features check licenses` | 1 error, `mock_instant` 0.6.1 `0BSD` | the same one; outrider passes through its entry |
| `cargo deny --workspace --all-features check -D unmatched-skip bans` | | `bans ok` |

The new tests:

| Test | Shows |
| --- | --- |
| `lxmf_outrider::a_message_round_trips_between_two_carriers_with_its_proofs` | two `OutriderCarrier`s over an in-process interface pair exchange a message each way through `LxmfAdapter`; each sender reads `ProtocolAcknowledged` and the receiver `ReceivedDirect`; the receiver shows the same id, title and content under the display name the sender's announce carried; the signed object each side keeps is the same bytes |
| `lxmf_outrider::a_message_from_a_sender_not_yet_heard_is_shown_once_it_announces` | with the sender's announce kept from the recipient, its message is proved (`ProtocolAcknowledged` at the sender) and the recipient's history stays empty; once the announce is let through, the message is recorded, once |
| `lxmf_outrider::a_stamp_the_recipient_asks_is_minted_and_a_message_without_it_is_dropped` | a message to a recipient asking cost 6 arrives; one sent by outrider's `send_direct` with no stamp is proved and not recorded; a sender given one stamp try against cost 16 fails as `Backend`, and neither side records |
| `lxmf_outrider::a_send_to_a_correspondent_never_heard_fails_and_records_nothing` | with `announce_wait` at 500 ms, a send to a destination never heard fails as `Backend`; the history and the conversation list stay empty |
| eight unit tests in `lxmf_adapter::tests`, on a scripted carrier | a proved send is `ProtocolAcknowledged`; an unproved one is `Unknown`; a failed send records nothing; received messages group by correspondent and record once; a message for another destination is not recorded; a key that is not 16 bytes of hex is `NotFound`; an empty draft is not sent; `Comms` qualifies LXMF conversations by this identity's destination |

### Stock LXMF

Stock is the Python reference, `lxmf` 1.3.2 on `rns` 1.6.2, installed into a virtualenv outside the repository with `pip` from PyPI. These are not the wheels retinue's signed fetch verifies, and retinue's `oracle/requirements.txt` was neither read from nor written. Command, from the repository root: `<venv>/bin/python -I crates/comms/oracle/lxmf_stock_round_trip.py`. The script starts `cargo run -p mere-comms --features lxmf-adapter --example lxmf_stock`, a debug build, and runs stock in its own process as a TCP client of the example's listener on loopback. Both sides keep RNS 1.6.2's network stamp rules, and both delivery destinations ask and enforce a stamp cost of 8.

| Run | Script | Result |
| --- | --- | --- |
| 1 | told the adapter whom to write as soon as stock's destination existed | FAIL: of ten checks, `stock's signature check passed` failed; stock had not heard the adapter's announce and marked the message unverified (Findings). Stock to adapter passed |
| 2 | waits for stock to hear the adapter's announce first | PASS, 14 lines |
| 3, 4 | adds `stock found its stamp valid at cost 8` | PASS, 15 lines each; stock heard the adapter after 41.1 s in run 4, and the whole run took 50.7 s |
| 5, by review, on `7c7c6d8` | as committed | PASS, exit 0; stock heard the adapter after 21.3 s; the adapter's message `36a0cc0e…` settled at 42.5 s with stamp value 8.46; stock's message `9205d6ef…` was DELIVERED at 48.3 s |

What a passing run shows, by line of its output:

| Direction | Lines |
| --- | --- |
| Adapter to stock | `stock received the adapter's message`; `stock read its title and content`; `stock and the adapter agree on its id`; `stock's signature check passed`; `stock found its stamp valid at cost 8`; `the adapter reports stock's proof as ProtocolAcknowledged` |
| Stock to adapter | `stock sent direct` (method 2); `stock records it DELIVERED, on the adapter's proof` (state 8); `the adapter shows the same id`; `the adapter shows its title and content`; `the adapter reports it ReceivedDirect` |

### gemot

gemot does not take `mere-comms`, so the step cannot reach it; it was run all the same.

| Command | Baseline: gemot `5410f54` on murm `314eecb` (step 9's after run) | After: on the step 8 tree |
| --- | --- | --- |
| `cargo test -p gemot --features relay-pool-runner --lib moot::relay -- --test-threads=1` | 28 passed, 3 ignored | 28 passed, 3 ignored |
| `cargo test -p gemot --features relay-pool-runner --example relay-pool` | 5 passed | 5 passed |
| `cargo check --workspace --all-targets` | exit 0 | exit 0 |

Not run: the other Murm packages' tests, since the step touches `crates/comms`, `deny.toml` and documents alone and no other Murm package takes `mere-comms`; the workspace check and clippy cover them for the build. turnstone, graphshell and retinue's signalman, which take `mere-comms` with no feature on, were read at the `/tmp/rev` reference clones and not built (Findings). No stock app (Sideband, NomadNet, MeshChat) was run: stock here is the `LXMF` Python package those apps are built on. No radio was used. Opportunistic and propagated delivery were not tried, since the adapter leaves them out. The round trip was not run against wheels from retinue's signed fetch.

### Landing, after layer_map D8

Mark answered question 9 on 2026-12-10 (layer_map D8), and the two held commits went onto `main` by cherry-pick: `1c252fc` as `90e9cc6`, with its comment in `deny.toml` and its message naming the ruling, and `7c7c6d8` as `4d9e734`, unchanged. `git diff` between the branch's tree and the landed tree shows `deny.toml`'s comment alone. retinue's `main` was still `89ebbc0`, the checkout the runs above resolved.

| Command, on `4d9e734` | Result |
| --- | --- |
| `cargo test -p mere-comms` | lib 28 passed; doc 1 passed |
| `cargo test -p mere-comms --features misfin-adapter` | lib 32 passed; doc 1 passed |
| `cargo test -p mere-comms --features lxmf-adapter` | lib 36 passed; `lxmf_outrider` 4 passed; doc 1 passed |
| `cargo deny --workspace --all-features check licenses` | 1 error, `mock_instant` 0.6.1 `0BSD`, as before; nothing on outrider |
| `cargo deny --workspace --all-features check -D unmatched-skip bans` | `bans ok` |
| `house convergence` | `bans ok`, exit 0 |
| `house line-ceiling` | exit 0 |

Not run again: the stock round trip, workspace clippy and the all-features check, the Rust sources being the same bytes as on the branch, and gemot, which does not take `mere-comms`.

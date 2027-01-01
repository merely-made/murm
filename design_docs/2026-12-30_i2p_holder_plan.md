# I2P holder on Emissary main and per-carrier holder identity

**Status, 2026-12-30: landed.** Phases 1 and 2 of bringing I2P release holding and publishing into Djinn (`graphshell/design_docs/graphshell_docs/implementation_strategy/2026-12-30_i2p_release_holder_plan.md`).

## Decisions

- **D1. Emissary from upstream git and I2P in Djinn (Mark, 2026-12-30).** "Murm takes Emissary from its main branch, then Djinn's release keeper can receive and serve releases over I2P, beside Tor."
- Draws on `retinue/design_docs/2026-11-02_i2p_sam_seam_plan.md` (2026-11-05: an I2P destination comes from a Personae `UnassociatedKeypair` linked to no persona; 2026-11-14: `murm-i2p` stays beside external routers such as i2pd) and `mere/design_docs/mere_docs/implementation_strategy/2026-11-03_release_log_plan.md` (D3, D4, R4, R5, R7).

## Phases and done-conditions

### Phase 1. Murm on Emissary upstream git

- Move `emissary-core` and `emissary-util` in `crates/murm-i2p/Cargo.toml` from crates.io `0.4.0` to `https://github.com/eepnet/emissary` (`branch = "master"`, upstream's default branch at `0928cf3`). Use `default-features = false` with `tokio` and `rustls` on `emissary-util` so OpenSSL and `aws-lc-sys` stay out of the dependency graph.
- Adapt `EmbeddedRouter::start` to Emissary's updated `Ntcp2Config` and `Ssu2Config` (`publish_ipv4`, `publish_ipv6`, `max_connections`), mapping `RouterConfig.publish` to `publish_ipv4` while `ipv6` is `false`. Keep `EmbeddedRouter`'s public interface unchanged.
- Refresh `duplicates.toml` and verify `house convergence`, `deny.toml` and `SOURCE-NOTICES.md`.
- Test a debug build of `crates/murm-i2p/tests/live_holder.rs` with `[profile.dev.package.emissary-core] debug-assertions = false` removed from root `Cargo.toml` to settle whether `emissary-core` still triggers debug assertions on the public I2P network. Keep the override if it panics and record the outcome in Findings.
- Done when: `cargo test --workspace` passes, `cargo tree -i openssl-sys` and `cargo tree -i aws-lc-sys` find neither crate, the `emissary-core` debug-assertion question is settled by a live run, and `live_holder` passes against public I2P twice in a row.

### Phase 2. Per-carrier holder identity and stable anonymous I2P destination

- Allow `HolderService` to sign acknowledgements with a carrier-specific `Ed25519Keypair` (`HolderService::with_signer`), while sharing the `HolderNode`'s stored logs, content and agreements without duplication. A holder serving both iroh and I2P can then prove and sign under an unassociated I2P identity that shares nothing with its device or iroh identity.
- Teach `SamFixture` (`crates/transport/src/i2p/fixture.rs`) to honour persistent `DESTINATION=<base64>` keys in `SESSION CREATE` and to bind an explicit loopback address when a test needs to simulate a router stop and restart on the same SAM port.
- Update `crates/murm-i2p/tests/live_holder.rs` so the holder's SAM session uses `Key::Persistent(anonymous_i2p_key(&holder_key))` and its `HolderService` signs under `holder_key`, restarting the embedded router between the publisher's push (after dropping the publisher) and the reader's fetch.
- Done when: a unit test proves a holder's iroh and I2P services share logs and agreements while sharing zero identity or signature keys; `live_holder` proves `anonymous_i2p_key` produces the same `.b32.i2p` destination before and after an `EmbeddedRouter` restart on the public I2P network; and the reader verifies and fetches the release after the publisher is gone.

## Findings

- 2026-12-30: `https://github.com/eepnet/emissary` has `HEAD` at `0928cf3bc87643c2907b4cd70a0170bcdbcab481` on `refs/heads/master`; the upstream repository has `master` and `v0.3`, with no `main` branch.
- 2026-12-30: Switching `emissary-util` to `default-features = false, features = ["tokio", "rustls"]` removes `openssl-sys` (`0.9.119`), `openssl`, `native-tls`, `tokio-native-tls` and `hyper-tls` from Murm's all-targets graph, and brings no `aws-lc-sys` into `murm-i2p` (`aws-lc-sys` in `--workspace --all-features` comes only from `murm-webrtc`/`str0m` and `iroh-relay`/`misfin`/`rcgen`). Upstream `emissary-util` moved `zip` from `4.6.1` to `9.0.5` with `deflate-flate2-zlib`, which links `libz-sys` alongside `emissary-util`'s existing `natpmp` and `rustls`'s `ring`.
- 2026-12-30: Three debug runs of `crates/murm-i2p/tests/live_holder.rs` with `[profile.dev.package.emissary-core] debug-assertions = false` removed did not trigger an assertion, yet a longer live public I2P run in `graphshell/host` (`a_held_release_opens_over_public_i2p_after_its_publisher_leaves`) panicked on `debug_assert!(false)` at `emissary-core/src/transport/ssu2/peer_test/mod.rs:1232` when a remote peer test returned a stale Charlie `RouterInfo` without a dialable IPv4 SSU2 address (in release mode Emissary logs at `debug` and returns). The `[profile.dev.package.emissary-core] debug-assertions = false` override is therefore kept in `murm/Cargo.toml` and added to `graphshell/host/Cargo.toml`.
- 2026-12-30: `SamFixture` (`crates/transport/src/i2p/fixture.rs:128-130`) previously ignored `DESTINATION=<private>` on `SESSION CREATE` and always minted a sequence-numbered destination, which prevented persistent destination round-trips and `NAMING LOOKUP` matches in offline fixture tests. `SamFixture` now parses persistent `PrivateKey` destinations, refuses active duplicate destinations, and supports `SamFixture::start_at` for restart tests on the same loopback SAM port.
- 2026-12-30: `anonymous_i2p_key` met a live public I2P router in `crates/murm-i2p/tests/live_holder.rs` on Emissary `0928cf3` (`debug-assertions = true`). First start reseeded 121 routers in 18.0 s, built push tunnels at 196.3 s (`trhly6gsnofh7dgafyevwrzkcr3ydjnx54nw5wt2jkjtlfpktvha.b32.i2p`), pushed 4 editions plus 1.3 MB of content and verified the unassociated I2P acknowledgement at 239.6 s, shut down and restarted in 0.3 s from 105 stored routers without reseeding, reopened the identical `.b32.i2p` destination and `mi2p1.` ticket at 362.7 s, and served the verified release and 1.3 MB payload to a cold reader at 396.3 s after the publisher had dropped.
- 2027-01-01: `HiddenTransport`'s accept loop (`crates/transport/src/hidden_transport.rs`) ended for good at the first failed accept while its I2P session lived on, and `accept` then waited for ever. Emissary answers a dial even when no accept is waiting (read in its code), so a dialer's stream can open and then time out in Noise setup.

## Progress

- 2026-12-30: plan opened on branch `i2p-in-djinn` from `27698c4`.
- 2026-12-30: Phase 1 landed. `murm-i2p` builds on Emissary `master` (`0928cf3`) with `rustls`, retains `[profile.dev.package.emissary-core] debug-assertions = false` after catching `emissary-core/src/transport/ssu2/peer_test/mod.rs:1232` on live I2P, refreshes `duplicates.toml` and `deny.toml` (`0BSD` for `mock_instant`), and passes `live_holder` twice in a row on public I2P.
- 2026-12-30: Phase 2 landed. `HolderService::with_signer` signs carrier-specific receipts over one shared `HolderNode` store, `SamFixture` honours persistent keys and port rebinding, unit tests verify zero shared key material across iroh, I2P and persona keys, and `live_holder` verifies `anonymous_i2p_key` across a live public I2P router restart.
- 2027-01-01: A failed accept on a live session is now logged and tried again after 100 ms, growing to 5 s. The loop ends when the I2P session closes, when the onion service ends, or when the transport is dropped, and every waiting `accept` then returns `Closed`. Accepts, accept errors, dials and failed Noise setups are logged without naming a ticket, destination or peer. Two new tests in `i2p_transport_tests.rs` fail on 404c52f and pass now, as does `cargo test --workspace` (419 tests).

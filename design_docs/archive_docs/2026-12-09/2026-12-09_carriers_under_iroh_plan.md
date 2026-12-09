# Carriers under iroh: plan

**Status (2026-12-09):** superseded by `design_docs/2026-12-09_layer_map_plan.md`. D3 carries over there; D1, D2 and D4 are reopened there as questions. Nothing was built.

2026-12-09 · Mark

## Verdict

A proposal reviewed on 2026-12-08 would have run a libp2p swarm over every Murm carrier, with iroh wrapped as one libp2p transport. The review found that iroh already has the carrier seam that proposal wanted: `unstable-custom-transports`, where a carrier hands datagrams to iroh and iroh runs QUIC over them. What sits on iroh today (p2panda's overlay, iroh-gossip, iroh-blobs, `murm-sync`, the relays) then reaches a carrier without a second session stack beside it.

Mark ruled four things. BLE goes beneath iroh, and Reticulum stays on `Transport` as murm_under_p2mere D7 had it (D1). Murm's own I2P carrier goes beneath iroh, on I2P-only endpoints (D2). The Noise that remains speaks libp2p's Noise spec, in our code on snow, checked against rust-libp2p's libp2p-noise (D3). No DHT (D4).

libp2p is not adopted as a framework. Most of its toolkit (identify, AutoNAT, DCUtR, circuit relay, rendezvous, mDNS, request-response) repeats what iroh, p2panda and the door already do, and the rest carries costs recorded in Findings.

## Target shape

```text
session layer   murm-sync, murm-overlay (p2panda), relays, resolve, holder
                  |
carrier layer   mere-transport: Transport trait
                  |-- IrohTransport        one endpoint per graph label (dramatis:persona_document D72)
                  |     |-- UDP and relays    IP endpoints, as today
                  |     |-- BLE               iroh custom transport, new (D1)
                  |     `-- I2P datagrams     iroh custom transport, new, I2P-only endpoints (D2)
                  |-- ReticulumTransport   retinue, unchanged (D1, murm_under_p2mere D7)
                  `-- memory
```

| What | Today | After |
| --- | --- | --- |
| Murm's I2P carrier | `I2pTransport`: a SAM STREAM per stream, each with its own Noise session | an iroh custom transport over SAM datagrams, in I2P-only endpoints |
| I2P relay | `murm/src/relay/i2p.rs`, a profile of its own | iroh's `RelayService` on I2P-only endpoints |
| BLE | none | an iroh custom transport over L2CAP channels |
| Reticulum | `ReticulumTransport`, Noise for the application binding | unchanged |
| Reticulum over I2P | retinue's `I2PInterface` over truchman's SAM STREAM | unchanged, on the same emissary router as the datagram session |
| Noise | `Noise_XX_25519_ChaChaPoly_BLAKE2b`, identity proofs after the handshake | libp2p's Noise spec on snow 0.10, the handshake hash still exported |
| DHT | none | none (D4) |

## Phases

Each phase is a feature target with its own done-conditions.

**BLE. A BLE carrier beneath iroh (D1)**

A crate in Murm's workspace implementing iroh's `CustomTransport`, `CustomEndpoint` and `CustomSender` over BLE L2CAP connection-oriented channels, with a `CustomAddr` form of its own. It is written without reading iroh-ble-transport's source, which is AGPL-3.0 (Findings).

- Done when: two hosts with IP transports cleared open an iroh connection over BLE alone, and `murm-sync` converges a space over it.
- Done when: p2panda's overlay (gossip, topic discovery) runs over that connection.
- Done when: the BLE path reports carrier facts (murm_under_p2mere D5) wherever open question 2 places them.

**I2P. Murm's I2P carrier beneath iroh (D2)**

truchman gains SAM datagram sessions (`retinue/crates/truchman`). An iroh custom transport carries QUIC over them through the emissary router `murm-i2p` embeds. An I2P-only endpoint is built from `Builder::empty()` with `clear_ip_transports`, `clear_relay_transports` and `clear_address_lookup`, port mapping off, and the I2P transport added. Its key is open question 1; the datagram style is open question 4.

- Done when: a test shows an I2P-only endpoint binds no UDP socket, opens no relay connection and publishes no address record, while two such endpoints hold a QUIC connection through emissary.
- Done when: `murm-sync` converges a space, and the overlay runs, between two I2P-only endpoints.
- Done when: iroh's `RelayService` relays between I2P-only endpoints with both legs on I2P, and `relay/i2p.rs`, `I2pTransport` and the `i2p-transport` feature are deleted.
- Done when: retinue's I2P interface tests pass with an iroh datagram session open on the same router.

**Noise. libp2p's Noise spec (D3)**

`transport::noise` (1,074 lines today) is reworked to libp2p's Noise spec: `Noise_XX_25519_ChaChaPoly_SHA256`, the `NoiseHandshakePayload` (identity key, a signature over `noise-libp2p-static-key:` and the static key, extensions) in handshake messages two and three, and 2-byte length framing. snow 0.10 stays the engine. The profile version moves, as the secure sessions plan requires of a wire change, and the BLAKE2b profile goes once its callers have moved (policy §3). The protocol declaration after the handshake stays Murm's: D3 covers the handshake, not multistream-select or yamux.

- Done when: transport-conformance holds rust-libp2p's libp2p-noise as a reference, and our handshake completes with it as initiator and as responder, then carries data both ways.
- Done when: Notochord's secure admission v2 still signs the handshake hash: `secure_admission_binding_preserves_carrier_and_binds_real_noise_facts` and `verified_facts_share_role_order_protocol_and_fresh_handshake_hash` pass on the new profile.
- Done when: the 14 setup-gate tests in `transport/src/security/tests.rs` pass on the new profile.
- Done when: no production code names the BLAKE2b suite.

## Decisions

### carriers_under_iroh D1. BLE goes beneath iroh; Reticulum stays on Transport

Question: Which project should own connections and streams across iroh, I2P, Reticulum over IP/WiFi and BLE: iroh custom transports, a libp2p swarm over every carrier (iroh wrapped by libp2p-iroh), or both side by side? Mark (2026-12-08): **"iroh custom transports (Recommended)"**. That contradicted murm_under_p2mere D7, which the question had not shown, so it went back with D7 in view. Mark (2026-12-09), choosing BLE beneath iroh with D7 standing for the rest: **"1 is fine. i understand reticulum's mtu constraint what's the deal with no i2p?"** The I2P half is D2.

- BLE is an iroh custom transport. Reticulum stays on `Transport` for D7's reasons: QUIC needs 1200-byte datagrams against Reticulum's 500, and Reticulum keeps its own link admission and announces.
- Not taken: a libp2p swarm as the hub; both side by side.

Links: area transport · amends murm_under_p2mere D7 · governs BLE · summary BLE is an iroh custom transport; Reticulum stays on Transport

### carriers_under_iroh D2. Murm's I2P carrier goes beneath iroh, on endpoints of its own

Question: Should Murm's own I2P carrier move beneath iroh? It would buy one QUIC handshake per peer in place of a SAM stream and a Noise handshake per Murm stream, p2panda's overlay and blobs on I2P, and one relay in place of two. It costs anonymity held by configuration where today it is structural, datagram support in truchman, and rewrites of `I2pTransport` and the I2P relay. Asked whether Reticulum over I2P survives (**"currently i2p is compatible with reticulum. would you still be able to do that with 1?"**): yes, retinue's `I2PInterface` runs over SAM STREAM and does not move. Mark (2026-12-09): **"Under iroh, own endpoint (Recommended)"**.

- An I2P-only iroh endpoint: built empty, with IP, relays and address lookup cleared and port mapping off, under a key the device's IP endpoint does not share, pinned by a test.
- iroh's `RelayService` replaces the separate I2P relay profile. `I2pTransport` and its Noise lane go.
- Not taken: I2P staying on `Transport`.

Links: area transport · amends murm_under_p2mere D7 · governs I2P · summary Murm's I2P carrier becomes an iroh custom transport on I2P-only endpoints; Reticulum over I2P is untouched

### carriers_under_iroh D3. The Noise that remains speaks libp2p's spec, in our code, checked against libp2p-noise

Question: Where Murm keeps Noise, should it switch to libp2p's Noise spec? Mark (2026-12-08): **"Conform to libp2p (Recommended)"**. Which code speaks it then? rust-libp2p's libp2p-noise exposes no handshake hash, and Notochord's secure admission v2 signs that hash. Mark asked to **"compare 1 and 3"** (our code against the crate as shipped), then to **"compare our validation with theirs"**. Mark (2026-12-09): **"1, checked against libp2p-noise (Recommended)"**.

- Our code on snow 0.10, reworked to libp2p's spec, still hands the handshake hash to admission v2. rust-libp2p's libp2p-noise is the interop reference in transport-conformance, in both roles. No libp2p crate enters production.
- Not taken: the reworked code with our tests only; libp2p-noise as shipped, which would move admission v2 to nonces swapped inside the channel at one more round trip.

Links: area transport · draws on `retinue/design_docs/2026-10-29_secure_sessions_and_live_interaction_plan.md` (N1, and its rule that a Murm profile wire change is versioned) · governs Noise · summary the remaining Noise lanes speak libp2p's Noise spec on snow, keep the handshake hash, and are checked against libp2p-noise

### carriers_under_iroh D4. No DHT

Question: Should the stack add a Kademlia DHT (libp2p) for finding peers and release holders? `murm-resolve` finds holders through p2panda's topic discovery and does not join the topic, so it never announces which logs it reads (`resolve/src/p2panda.rs:7-11`). A Kademlia provider lookup shows its key to every node on the path. With carriers beneath iroh, p2panda's discovery reaches them without a DHT. Mark (2026-12-08): **"No DHT (Recommended)"**.

- Discovery stays with p2panda topics, iroh's address lookup and persona documents.
- Not taken: Kademlia for public logs only; Kademlia everywhere.

Links: area transport · draws on murm_under_p2mere D6 · summary no DHT; discovery stays with p2panda topics, iroh address lookup and persona documents

## Open questions

Not ruled. Each goes to Mark as its phase reaches it.

1. Which key an I2P-only endpoint binds. Under dramatis:persona_document D72 a graph's label has one carrier key, which its IP endpoint binds. Candidates: a second label per graph, one anonymous key per device, a key per session. A custody question for Dramatis.
2. Where carrier facts (murm_under_p2mere D5) attach when one iroh connection runs over several paths. iroh's configurable path selection (#4232) is the likely hook; not read.
3. Whether a BLE path and IP paths may share one endpoint. A peer holding both learns where the device sits on the network and that it is physically near.
4. Repliable I2P datagrams, which carry the sender's destination and a signature in every packet, or anonymous datagrams with a session tag of ours.
5. Whether the plain-TCP Noise lane stays, given iroh's relays already carry traffic over TCP.

## Findings

Verified against source on 2026-12-08 and 2026-12-09.

- iroh's custom transports: `CustomTransport` binds a `CustomEndpoint`, which receives datagrams and makes `CustomSender`s, with QUIC above (`iroh/src/socket/transports/custom.rs`, behind `unstable-custom-transports`). The builder can make an endpoint with no IP paths: `Builder::empty`, `clear_ip_transports`, `clear_relay_transports`, `clear_address_lookup`, `portmapper_config`, `add_custom_transport` (`iroh/src/endpoint.rs:194, 511, 518, 624, 825, 852` on main). iroh released 1.4.1 on 2026-10-22, 1.4.2 and 1.5.0 on 11-19, and 1.6.0 on 12-02.
- iroh-ble-transport 0.6.0 is AGPL-3.0-or-later (crates.io). Its source stays out of the BLE phase.
- Murm's Noise has production callers in three crates: `murm/src/session_lane.rs:208, 254`, `murm/src/relay/i2p.rs:65, 111`, `sync/src/sync_lane.rs:147, 218, 312, 334, 356`, `sync/src/sync_lane/spaces.rs:158`, and `transport/src/i2p_transport.rs`. The setup gate builds on its framing (`transport/src/security.rs:38`). Its tests (9 in `noise/tests.rs`, 14 in `security/tests.rs`) all run Murm against Murm; transport-conformance carries BLAKE3, RFC 8032 and RaptorQ vectors and none for Noise.
- libp2p-noise 0.48 runs on snow 0.10 with 2-byte length framing. Its `Output` holds only the framed transport state and exposes no handshake hash (`transports/noise/src/io.rs:40`). It depends on libp2p-core 0.45, libp2p-identity 0.3.1 (ed25519-dalek 3), multiaddr 0.19, multihash, prost 0.14, futures and asynchronous-codec. Its tests are a QuickCheck property over random messages through XX (`tests/smoke.rs`) and certhash tests; cross-implementation runs are in `interop-test.yml`, whose latest completed run on master (2026-12-04) failed, pairing not checked.
- truchman speaks SAM `STYLE=STREAM` only (`retinue/crates/truchman/src/proto.rs`). emissary's SAM bridge offers repliable datagrams (Datagram1 and Datagram2) and anonymous ones (`emissary-core/src/sam/parser.rs:82-93`).
- retinue's `I2PInterface` is HDLC over SAM STREAM through truchman, byte-compatible with stock RNS (`retinue/crates/retinue/src/endpoint/i2p.rs:1-6`).
- Murm's relays stay on one carrier: `RelayService` takes one `IrohTransport` for both legs (`murm/src/relay/session.rs:155-162`), and the I2P relay is I2P-only by design (`murm/src/relay/i2p.rs:4`).
- libp2p as the hub, weighed for D1. rust-libp2p lists two maintainers; of its commits since 2026-06-01, 63 are dependabot and 15 come from one maintainer; it released 0.56.0 on 2025-06-28, 0.57.0 on 2026-09-11 and 0.57.1 on 2026-10-15. In tree it has no Bitswap, WebTransport only as a browser client, and native WebRTC at 0.11.0-alpha on webrtc-rs. rust-multiaddr refuses unknown protocol codes (`src/protocol.rs:470`), so private codes for Reticulum or iroh mean a patched crate. gossipsub sends on a peer's first connection (`protocols/gossipsub/src/behaviour.rs:3299`), so it cannot be kept off a slow carrier from outside. libp2p-iroh is 0.1.3, MIT, from one developer. p2panda's aquadoggo ran on libp2p 0.53.2 before p2panda-net moved to iroh, and iroh itself began on rust-libp2p ([iroh discussion #1277](https://github.com/n0-computer/iroh/discussions/1277)).
- BLE L2CAP connection-oriented channels allow SDUs up to 65,535 bytes in the Bluetooth Core specification, above QUIC's 1200; what each platform API negotiates is not verified.

## Progress

2026-12-09: plan filed from the libp2p review of 2026-12-08; D1 to D4 ruled.

## Risks

| Risk | Where it bites | Guard |
| --- | --- | --- |
| The custom-transport API changes | BLE and I2P, at each iroh intake | both phases' tests run at every iroh bump |
| An I2P-only endpoint touches IP | I2P, if a builder default changes or a clear is missed | I2P's no-IP test |
| QUIC timers tuned for the internet | I2P, where tunnel round trips run a second or more | the I2P done-conditions run through emissary, not a fake |
| AGPL code in an MPL crate | BLE | the BLE phase does not read iroh-ble-transport |
| The handshake drifts from libp2p's spec | Noise | the libp2p-noise interop test in transport-conformance |

**Read for this plan**

- `murm/crates/transport/src/`: `lib.rs`, `transport.rs`, `accepted.rs`, `noise.rs`, `security.rs`; `murm/crates/sync/src/sync_lane.rs`; `murm/crates/murm/src/relay.rs`, `relay/session.rs`, `relay/i2p.rs`; `murm/crates/overlay/src/lib.rs`, `iroh_endpoint/carrier.rs`; `murm/crates/resolve/src/p2panda.rs`, `carrier.rs`; `murm/crates/webrtc-carrier/src/lib.rs`, `invite.rs`, `native/answerer.rs`
- `dramatis/design_docs/2026-12-04_persona_document_plan.md` (D17 to D19, D72); `retinue/design_docs/2026-10-29_secure_sessions_and_live_interaction_plan.md`; `mere/design_docs/mere_docs/research/2026-10-29_stack_ownership_audit/network.md`
- `retinue/crates/truchman/src/proto.rs`, `retinue/crates/retinue/src/endpoint/i2p.rs`, `crates/emissary/emissary-core/src/sam/`
- On GitHub at main: `n0-computer/iroh` (`iroh/src/socket/transports/custom.rs`, `iroh/src/endpoint.rs`, `CHANGELOG.md`), `libp2p/rust-libp2p` (`transports/noise`, `protocols/gossipsub/src/behaviour.rs`, `README.md`, workflows), `multiformats/rust-multiaddr` (`src/protocol.rs`), `p2panda/aquadoggo` (`aquadoggo/Cargo.toml`); crates.io metadata for libp2p-iroh, libp2p-community-tor, iroh-ble-transport and libp2p

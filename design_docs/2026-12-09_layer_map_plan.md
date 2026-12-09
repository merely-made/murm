# Layer map: Murm as the glue

**Status (2026-12-09):** plan. Supersedes `archive_docs/2026-12-09/2026-12-09_carriers_under_iroh_plan.md`, whose D3 carries over here unchanged and whose D1 and D2 are replaced by layer_map D1 and whose D4 is open again as question 3 (policy §11.2: a contradicting answer goes back as a question). One decision ruled; nothing built.

2026-12-09 · Mark

## Why this plan

The libp2p review ran from tools to everything. Mark (2026-12-09): **"I don't think it makes sense to do kademlia and gossipsub on everything… nor everything as an iroh custom transport. Perhaps it's unclear what we're even trying to do…"** and **"gossibsub and kedemlia should be maybe like a public commons, but i think the baseline ought to not disclose your key as you check stuff out. isn't that why we wanted to do p2mere discovery with iroh?"**

So this map starts from the jobs the stack does, names who does each one today, and keeps outside projects where they stand alone. Murm stays the glue: what it carries (persona and device documents at the door, Notochord's binding, carrier facts, setup budgets) is the stack's own, and a libp2p swarm would add none of it.

## The jobs, and who does them

| Job | Owner | State |
| --- | --- | --- |
| 1. Reach a known device over whatever link exists | `mere-transport` `Transport`: iroh, Reticulum, I2P, WebRTC, memory. Dial by author through the directory, documents at the door | built; BLE missing (D1) |
| 2. Keep a space in sync, catch-up and live | `murm-sync`: `StreamSync` catch-up and live mode over any `Transport`; peers from a `PeerSource` (murm_under_p2mere D42); relay with dedup (D44) | built since B4 |
| 3. Messages that survive offline gaps | a space's log: catch-up covers gaps, an always-on member covers peers never online together | built |
| 3b. Talk to Reticulum's own users (Sideband, NomadNet, MeshChat) | LXMF through retinue and outrider, reached through `mere-comms` | adapter not written |
| 4. Find peers or content with no address in hand | invitation routes (resolve's `Hint`: `peer:`, `noise+tcp://`, `i2p:`, `onion:`, `rns:`, D39, D40); p2panda topic discovery on iroh; Reticulum announces for public spaces (D41); mDNS | built; public commons is question 3 |
| 5. Bridge peers that share no carrier | operations: a member joined on two carriers forwards under D44. Live streams (calls, co-op): `RelayService` | operations built; live streams on one carrier only |

```text
apps            Signalman, Turnstone, Gemot, Isocosm ...
                  |
comms           mere-comms: Misfin adapter, LXMF adapter (new)
                  |
session layer   murm-sync: JoinedSpace, StreamSync (catch-up + live),
                  D44 relay, PeerSource; murm-overlay (p2panda discovery, gossip
                  as a PeerSource, address book); resolve, holder; RelayService
                  |
door            persona + device documents (P4a), Notochord binding,
                  carrier facts (D5), setup budgets
                  |
carrier layer   mere-transport: Transport
                  |-- iroh            QUIC, its relays, hole punching, blobs
                  |-- Reticulum       retinue, LoRa and fast interfaces
                  |-- I2P             emissary via murm-i2p       \
                  |-- BLE             new (D1)             } stream carriers:
                  |-- Noise on TCP    noise+tcp://                 }  libp2p Noise + yamux
                  |-- WebRTC          murm-webrtc                 /
                  `-- memory
replication     p2mere-core, -store, -sync, -discovery: no carrier

beside, opt-in  public commons on IP (question 3), its own key (question 4)
```

## One live-push path per link

iroh has two today. `JoinedSpace` pushes live through `StreamSync` live mode and D44 relay on every carrier, iroh included. Murm's conversation crate also broadcasts posts over iroh-gossip (`crates/murm/src/gossip_sync.rs`, 496 lines).

The path is `StreamSync` live mode with D44 relay, on every carrier. iroh-gossip stays on iroh only as a `PeerSource` (`GossipPeers`, `crates/sync/src/space/peers.rs`), supplying neighbours, not carrying operations. The second path goes with the conversation crate (question 2). Mark (2026-12-09): **"so, the cable stuff in murm, we definitely don't need that."** and **"like lxmf would be plenty"**.

LXMF is the bridge to Reticulum's own users, not the stack's message store: inside the stack, a space's log already is one.

## Identity across layers

Persona document D72 gives each personal graph its own author key and carrier key, under a label hashed from the graph id. Mark's **"i'm ok with one swarm key per device"** (2026-12-09) answered a question about one libp2p swarm over every carrier, which this map does not build. Reconciled:

- Carriers, authors and the door keep D72: a graph's host binds its graph's carrier key.
- The one-key-per-device answer carries over only to the public commons, if built. That key sits under a label of its own and is never a graph's key, so browsing the commons discloses no graph key. Whether it is per device or per session is question 4.
- iroh relays and iroh's address lookup see whichever carrier key an endpoint binds. Per-graph keys keep those observers from linking graphs.

## Relays compared

| | iroh relay | libp2p circuit relay v2 | Murm `RelayService` |
| --- | --- | --- | --- |
| Moves | encrypted QUIC packets, keyed by endpoint id | a stream, end to end Noise + yamux | a stream, under grants and pool budgets |
| Who can use it | iroh endpoints | libp2p nodes at both ends | Murm hosts in the pool |
| Default limits | none per circuit | 2 minutes, 128 KiB | owner-set budgets |
| Crosses carriers | no | yes, in principle | no: one `IrohTransport` for both legs (`crates/murm/src/relay/session.rs:155-162`) |

iroh's relay already covers reachability on IP. A libp2p relay would need libp2p at both ends of every circuit. So bridging live streams across carriers is Murm's relay with a leg per carrier (phase Relay), not circuit relay.

## Borrowed, not adopted

- **libp2p's Noise spec**, in our code on snow, checked against libp2p-noise (carriers_under_iroh D3, carried below).
- **The `yamux` crate**, standalone, on the stream carriers, so one handshake serves many streams to a peer.
- **Not multiaddr.** resolve's `Hint` grammar already names every carrier's route, and rust-multiaddr refuses unknown protocol codes (carriers_under_iroh Findings).
- **Not the swarm**, except possibly as the commons beside the glue (question 3).

## Phases

**Noise. libp2p's Noise spec (carriers_under_iroh D3, unchanged)**

`transport::noise` moves to `Noise_XX_25519_ChaChaPoly_SHA256` with the `NoiseHandshakePayload` in handshake messages two and three, 2-byte framing, on snow 0.10. The profile version moves; the BLAKE2b profile goes once its callers have moved. The protocol declaration after the handshake stays Murm's.

- Done when: transport-conformance holds libp2p-noise as a reference, and our handshake completes with it as initiator and as responder, then carries data both ways.
- Done when: Notochord's secure admission v2 still signs the handshake hash: `secure_admission_binding_preserves_carrier_and_binds_real_noise_facts` and `verified_facts_share_role_order_protocol_and_fresh_handshake_hash` pass on the new profile.
- Done when: the 14 setup-gate tests in `transport/src/security/tests.rs` pass on the new profile.
- Done when: no production code names the BLAKE2b suite.

**Mux. yamux on the stream carriers**

- Done when: two `I2pTransport` hosts open several streams on different ALPNs over one SAM stream and one Noise handshake.
- Done when: the same holds for `noise+tcp://`.
- Done when: setup budgets apply per connection, and `AcceptedSession` facts per stream are unchanged.

**Relay. Murm's relay across carriers**

- Done when: `RelayService` takes a carrier per leg, and a live stream bridges an iroh-only host and a Reticulum-only host (Reticulum over TCP) through one host holding both.
- Done when: the I2P-only rule still holds: a relay with one leg on I2P refuses a clearnet leg unless its owner allows it.

**LXMF. A comms adapter**

- Done when: `mere-comms` has an LXMF adapter beside Misfin's, backed by outrider, and a message round-trips with stock LXMF 1.3.2.

**Cable. Retire the conversation crate (waits on question 2)**

- Done when: `crates/murm` (cabals, `gossip_sync.rs`, `mere/cable/v1`) and `mere-comms`' `murm-adapter` are gone, and every consumer outside Murm builds on main.

**BLE. A stream carrier on `Transport` (D1)**

A `Transport` over BLE L2CAP connection-oriented channels, with libp2p Noise and yamux, written without reading iroh-ble-transport's AGPL source.

- Done when: two hosts with no IP open a secured session over BLE alone, and `StreamSync` converges a space over it, catch-up and live.
- Done when: several ALPNs share one L2CAP channel and one handshake.
- Done when: the BLE carrier reports carrier facts (murm_under_p2mere D5).

**I2P. Stays a stream carrier (D1)**

`I2pTransport` stays on SAM STREAM through emissary; the Mux phase gives it one handshake per peer. truchman needs no datagram sessions.

- Done when: the Mux phase's I2P done-condition holds.

**Commons (waits on questions 3 and 4)** gets done-conditions when answered.

## Decisions

carriers_under_iroh D3 stands and is cited from there.

### layer_map D1. BLE and I2P stay stream carriers on Transport

Question: Should BLE and I2P go beneath iroh, or stay stream carriers on Transport? Mark (2026-12-09): **"Stream carriers on Transport"**.

- BLE and I2P are `Transport` carriers with libp2p Noise and yamux. iroh blobs and the overlay do not reach them; spaces sync over them through `StreamSync`.
- Not taken: both beneath iroh (carriers_under_iroh D1 and D2); BLE beneath iroh with I2P not.

Links: area transport · replaces carriers_under_iroh D1, carriers_under_iroh D2 · governs BLE, I2P, Mux · summary BLE and I2P are stream carriers on Transport with libp2p Noise and yamux

## Open questions

Not ruled. Each goes to Mark.

1. Answered as layer_map D1.
2. May the conversation crate and `murm-adapter` be deleted? Murm's plans name Inker (D33), Turnstone's peer probes (D34) and Moot's co-op adapter (D35) near this code; whether they use the crate is not checked.
3. **Reopens carriers_under_iroh D4.** Is there a public commons: Kademlia, and maybe gossipsub, as an opt-in libp2p swarm on IP beside the glue? Never for private spaces, which keep p2panda topic discovery and invitation routes.
4. If there is a commons, is its key one per device under its own label, or one per session?

## Findings

Verified against source on 2026-12-09 at `cd52462`.

- `PeerSource` is `crates/sync/src/space/peers.rs:90`; `GossipPeers` is its iroh source, on the space's peer-sampling topic.
- `crates/murm/src/gossip_sync.rs` (496 lines) broadcasts cabal posts on iroh-gossip and runs LogSync on the derived overlay topic.
- `RelayService` holds one `carrier: Arc<IrohTransport>` (`crates/murm/src/relay/session.rs:155-162`).
- resolve's p2panda adapter asks who the address book tags with a log's topic and does not subscribe, so a reader never announces which logs it reads (`crates/resolve/src/p2panda.rs:1-6`).
- resolve's `Hint` grammar holds `noise+tcp://`, `i2p:`, `onion:` and `rns:` (`crates/resolve/src/hint.rs:22-29`).
- Inside Murm, only `mere-comms`' optional `murm-adapter` depends on the conversation crate (`crates/comms/Cargo.toml:24,32`).
- Persona document D72: per-graph author and carrier keys under a label hashed from the graph id (`dramatis/design_docs/2026-12-04_persona_document_plan.md`).
- rust-libp2p's circuit relay v2 defaults cap a circuit at 2 minutes and 128 KiB, and both ends run Noise and yamux end to end; not rechecked against source today.

## Progress

2026-12-09: plan filed; carriers_under_iroh archived, D3 carried, D1, D2 and D4 reopened.
2026-12-09: layer_map D1 ruled: BLE and I2P stay stream carriers on Transport.

## Risks

| Risk | Where it bites | Guard |
| --- | --- | --- |
| The handshake drifts from libp2p's spec | Noise | the libp2p-noise interop test |
| A mux lets one peer hold many streams cheaply | Mux | setup budgets per connection; per-stream accept bounds unchanged |
| A cross-carrier relay leaks an anonymous leg's peer to a clearnet leg | Relay | the I2P-only rule as a relay policy, with a test |
| A commons key gets reused as a graph key | Commons | a separate label, pinned by a test |

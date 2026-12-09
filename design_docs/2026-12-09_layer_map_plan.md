# Layer map: Murm as the glue

**Status (2026-12-09):** plan. Supersedes `archive_docs/2026-12-09/2026-12-09_carriers_under_iroh_plan.md`, whose D3 carries over here unchanged and whose D1 and D2 are replaced by layer_map D1 and whose D4 is open again as question 3 (policy §11.2: a contradicting answer goes back as a question). Two decisions ruled; nothing built. Corrected the same day against source at `e531f0d` (Findings, second block).

2026-12-09 · Mark

## Why this plan

The libp2p review ran from tools to everything. Mark (2026-12-09): **"I don't think it makes sense to do kademlia and gossipsub on everything… nor everything as an iroh custom transport. Perhaps it's unclear what we're even trying to do…"** and **"gossibsub and kedemlia should be maybe like a public commons, but i think the baseline ought to not disclose your key as you check stuff out. isn't that why we wanted to do p2mere discovery with iroh?"**

So this map starts from the jobs the stack does, names who does each one today, and keeps outside projects where they stand alone. Murm stays the glue: what it carries (persona and device documents at the door, Notochord's binding, carrier facts, setup budgets) is the stack's own, and a libp2p swarm would add none of it.

## The jobs, and who does them

| Job | Owner | State |
| --- | --- | --- |
| 1. Reach a known device over whatever link exists | `mere-transport` `Transport`: iroh, Reticulum, I2P, memory. Noise on TCP and WebRTC reach the session layer through entry points of their own, not `Transport` (Findings). Dial by author through the directory, documents at the door | built; BLE missing (D1) |
| 2. Keep a space in sync, catch-up and live | `murm-sync`: `StreamSync` catch-up and live mode over any `Transport`; peers from a `PeerSource` (murm_under_p2mere D42); relay with dedup (D44) | built since B4 |
| 3. Messages that survive offline gaps | a space's log: catch-up covers gaps, an always-on member covers peers never online together | built |
| 3b. Talk to Reticulum's own users (Sideband, NomadNet, MeshChat) | LXMF through retinue and outrider, reached through `mere-comms` | adapter not written |
| 4. Find peers or content with no address in hand | invitation routes (resolve's `Hint`: `peer:`, `noise+tcp://`, `i2p:`, `onion:`, `rns:`, D39, D40); p2panda topic discovery on iroh; Reticulum announces for public spaces (D41); mDNS | built; public commons is question 3 |
| 5. Bridge peers that share no carrier | operations: a member joined on two carriers forwards under D44. Live streams (calls, co-op): `RelayService` | operations built on one carrier at a time: a member on two carriers does not forward between them yet (phase Legs); live streams on one carrier only |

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
- A `ReticulumTransport` holds one identity, and so does a retinue `Endpoint`. A key per graph on Reticulum is an endpoint per graph today (Findings; question 6).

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
- Done when: the same holds for `noise+tcp://`. That route is `NoiseListener`, which is not a `Transport` (Findings), so its mux lands in the listener.
- Done when: setup budgets apply per connection, and `AcceptedSession` facts per stream are unchanged.

**Once. One handshake where the carrier already proved the peer**

`SpaceHost::noise` runs Noise inside every carrier but iroh. On I2P that is a second handshake: `I2pTransport` already secures each stream with one. `SpaceHost::native` takes only iroh streams, because the gate's native mode does (Findings).

- Done when: a space host on `I2pTransport` admits on the carrier's own proof, with one Noise handshake per connection, and `space_converge` passes over I2P that way.
- Done when: a carrier that reports no proved peer (Reticulum) cannot take that path and still goes through Noise.
- Done when: the session's security facts on that path carry the carrier's handshake hash, so Notochord binds the same channel it does under Noise.

**Legs. One space host over several carriers**

D44 relays between the sessions of one lane, and a `SpaceHost` holds one carrier. A member on iroh and on Reticulum therefore holds two hosts, and an operation that arrives on one is stored without being pushed on the other (Findings). `host.rs` already hides its carrier behind `Dialer`.

- Done when: one `SpaceHost` takes several carriers, accepts on each, and dials a peer on a carrier that holds a route to it.
- Done when: `space_converge` has three hosts in a line, iroh only, both, Reticulum only (Reticulum over TCP), and they converge on prior history and on a live operation relayed through the middle.
- Done when: a peer reachable on two carriers holds one session, and which carrier it keeps follows carrier facts under a setting.
- Holds only where a member proves one key on every carrier. D72's one carrier key per graph gives that; a carrier bound to another key would show the lane two peers.
- *Mine, to be judged:* one host with several carriers, not two hosts with the app forwarding through `JoinedSpace::publish`.

**Relay crate. Move the relay out of the conversation crate (D2)**

`RelayService`, its budgets and `Admission`/`Credentials` live in `crates/murm` beside the cabal code, and gemot builds on them (Findings).

- Done when: a crate `murm-relay` holds `relay/`, `Admission` and `Credentials`, with the wire protocol names unchanged, and `crates/murm` has no `relay` or `relay-i2p` feature.
- Done when: gemot's relay host, its three relay test modules and its `relay-pool` example build and pass against `murm-relay`.

**Relay. Murm's relay across carriers**

- Done when: `RelayService` takes a carrier per leg, and a live stream bridges an iroh-only host and a Reticulum-only host (Reticulum over TCP) through one host holding both.
- Done when: the I2P-only rule still holds: a relay with one leg on I2P refuses a clearnet leg unless its owner allows it.
- `relay/i2p.rs` is a second relay on raw SAM sessions with protocol names of its own, there because `RelayService` is fixed to iroh (Findings). It stays as it is until the rule can be stated per leg (question 7).

**LXMF. A comms adapter**

- Done when: `mere-comms` has an LXMF adapter beside Misfin's, backed by outrider, and a message round-trips with stock LXMF 1.3.2.

**Cable. Retire the conversation code (D2; after Relay crate)**

- Done when: gemot's `crates/commons` tests no longer take `CabalId`, `CabalKey` or `CabalKeyring` as fixtures.
- Done when: isocosm's `isonetry` no longer imports `murm::CabalMembership`.
- Done when: `crates/murm` (cabals, `gossip_sync.rs`, `SessionLane`, `mere/cable/v1`), `mere-comms`' `murm-adapter`, the comms model's `Murm` protocol kind and the pane's cabal ticket are gone.
- Done when: gemot, isocosm, turnstone and graphshell build on their `main` against Murm's.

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

### layer_map D2. The conversation code goes, after the relay moves out

Question: May the conversation crate and `murm-adapter` be deleted? Mark (2026-12-09), on a list of three cuts (the conversation code, the BLAKE2b profile, the relay's fixed `IrohTransport`) and a review that found the relay inside the crate: **"those cuts i agree with regardless, caveated by this review"**.

- The cabal code, `gossip_sync.rs`, `SessionLane`, `mere/cable/v1` and `mere-comms`' `murm-adapter` go.
- The caveat: `relay` and `Admission`/`Credentials` share the crate and move to `murm-relay` first; gemot and isocosm come off the crate before it is deleted (Findings).
- The other two cuts are phases already: the BLAKE2b profile under Noise, the relay's fixed carrier under Relay.

Links: area transport · draws on layer_map D1 · governs Relay crate, Cable · summary The conversation code is retired once the relay has its own crate and gemot and isocosm are off it

## Open questions

Not ruled. Each goes to Mark.

1. Answered as layer_map D1.
2. Answered as layer_map D2. Who uses the crate is checked (Findings).
3. **Reopens carriers_under_iroh D4.** Is there a public commons: Kademlia, and maybe gossipsub, as an opt-in libp2p swarm on IP beside the glue? Never for private spaces, which keep p2panda topic discovery and invitation routes.
4. If there is a commons, is its key one per device under its own label, or one per session?
5. Does private topic discovery run on the stream carriers? D1 keeps the overlay on iroh, so on I2P, BLE and Reticulum a space finds peers by invitation routes and announces only. p2panda's discovery protocol runs over any sink and stream (`retinue/design_docs/2026-11-25_repository_layers_plan.md` D8), so it could be one more `PeerSource` over `Transport`. Two conditions if so (Findings): `share_nodes_with_common_topics` on, and an address book per exposure class, so a session on an anonymous link never carries clearnet routes. Recommended: yes, after Mux, refused on narrowband links.
6. Which key does a radio carrier bind? Refines persona document D72 for BLE and Reticulum. D72 gives each graph a carrier key and did not take one endpoint for all graphs. On a radio a key per graph costs an advert, or a retinue endpoint, per graph. The other way: one key per device on the outer link, listed in no document, with the graph's carrier key proven inside the session. Recommended: on BLE the device key, fresh at each start, since BLE is one hop and nothing dials it by key. On Reticulum the device key for now, which is what the carrier does today, and a key per graph as the target: a Reticulum identity rides every invitation's `rns:` hint, so one per device links that device's graphs to anyone holding two invitations. The target needs retinue to hold several identities on one endpoint, an announce switch per destination, and the native Reticulum profile proving the graph's key (Findings).
7. Is what the other side learns about you a fifth carrier fact? Refines murm_under_p2mere D5, which ruled four. Today it is `CarrierClass::resolution()` in murm-holder, read only there. The Relay phase's I2P-only rule and question 5's address book both need it. Recommended: yes, on `IngressContext`, with holder reading it from there.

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

Verified against source on 2026-12-09 at `e531f0d`, with gemot `c278d10`, isocosm `9aaa9ba`, turnstone `9da9d54`, graphshell `845fa3d`, inker `b2e3478`, knot-editor `8801e8d`, retinue `b1c47b3`, p2mere `6a34fff` and dramatis `b0fcf2e`.

- `Transport` is implemented by `IrohTransport`, `MemoryTransport`, `ReticulumTransport`, `I2pTransport` and the overlay's two wrappers (`crates/sync/src/overlay/host.rs:334,363`). `NoiseListener`, the `noise+tcp://` route, is not one by choice (`crates/transport/src/noise.rs:388-395`), and murm-webrtc has no implementation.
- The relay sits in the conversation crate: `pub mod relay` at `crates/murm/src/lib.rs:65-66`, `Admission` and `Credentials` in `session_lane.rs:105,123`, re-exported at `lib.rs:89-92`. Those two types are all the relay takes from the crate (`relay/session.rs:6`, `relay/channel.rs:6`, `relay/i2p.rs:10`). `SessionLane` itself serves a cabal and goes with it.
- Outside Murm, two repositories use the crate. gemot: `crates/gemot` takes it under `features = ["relay"]` in `src/moot/relay/{view,host,i2p_offer}.rs`, `host/worker.rs`, `tests/{native,host,i2p}.rs` and `examples/relay-pool/{run,config}.rs`; `crates/commons/src/chat/tests.rs:21` borrows `CabalId`, `CabalKey` and `CabalKeyring`. isocosm: `crates/isonetry/src/campaign_secrets.rs:9` takes `CabalMembership` (feature `campaign-murm`). turnstone takes `mere-comms`' model with no adapters (`ports/graphshell/Cargo.toml:237-238`); graphshell, mere, inker and knot-editor take neither. So D33 to D35's neighbours do not hold the crate up.
- A `SpaceHost` is "one space sync service on one carrier" (`crates/sync/src/space/host.rs:110-117`), and relay is between the sessions of one lane (`space/lane.rs:32-37`). `space_converge` runs each carrier alone (`crates/sync/tests/space_converge.rs:144,173,219-221`); no test mixes two. An app can forward by hand through `JoinedSpace::publish` (`joined_space.rs:247`).
- `crates/sync/src/space/lane.rs` is 600 lines, at the line ceiling.
- I2P runs Noise twice. `I2pTransport` secures each SAM stream (`crates/transport/src/i2p_transport.rs:167,244`), and its space hosts are `SpaceHost::noise` (`space_converge.rs:219-221`). `SpaceHost::native` requires `Stream = IrohStream` (`host.rs:172-174`): the gate's native mode takes an `IrohStream` under feature `iroh` (`crates/transport/src/security.rs:551-555`), and the host keeps the iroh connection until the dialer closes (`host.rs:60`).
- p2panda's discovery shares every known node by default: `share_nodes_with_common_topics` is `false` unless set, and `gather_transport_infos` then returns `all_node_infos()` whatever the topics in common (`p2mere/p2panda-discovery/src/psi_hash.rs:51-55,118-143`). The overlay builds the protocol with that default (`crates/overlay/src/discovery/actors/session.rs:122`). With the flag on, a node still always sends its own transport info.
- The Reticulum carrier is built from one keypair (`crates/transport/src/reticulum_transport/builder.rs:31`), and a retinue `Endpoint` holds one identity (`retinue/crates/retinue/src/endpoint/runtime.rs:82`). One announce period covers every destination, 5 s unless set, with no way to leave one out (`reticulum_transport.rs:80,462-477`). A dial by route asks the network for a path and needs no announce heard first (`reticulum_transport/routes.rs:10-15`).
- Reticulum reports no proved peer for an inbound link (`crates/transport/src/accepted.rs:25-27`), so its space hosts run Noise inside the link. The native Reticulum profile that would replace it is deferred: it needs a verified link binding and an application-proof adapter (`retinue/design_docs/2026-10-29_secure_sessions_and_live_interaction_plan.md`, Deferred and follow-on).
- `relay/i2p.rs` (261 lines) is its own channel and service on raw `I2pSession`s, under `murm/relay/i2p/stream/v1` and `murm/relay/i2p/recipient/v1` (`:23-25`). gemot's `i2p_offer.rs` builds on it.
- What a peer learns is `Resolution`, set by `CarrierClass::resolution()` (`crates/holder/src/pool.rs:24-31,62-68`). `IngressContext` has no such field (`crates/transport/src/accepted.rs:92-108`).
- D72 is a key per graph on each device, and names what it did not take: "one label for all graphs, with the graphs' hosts sharing one endpoint" (`dramatis/design_docs/2026-12-04_persona_document_plan.md`, D72).

## Progress

2026-12-09: plan filed; carriers_under_iroh archived, D3 carried, D1, D2 and D4 reopened.
2026-12-09: layer_map D1 ruled: BLE and I2P stay stream carriers on Transport.
2026-12-09: corrected against source at `e531f0d`. Jobs 1 and 5 restated; phases Once, Legs and Relay crate added; Cable moved behind Relay crate; layer_map D2 recorded; questions 5 to 7 added.

## Risks

| Risk | Where it bites | Guard |
| --- | --- | --- |
| The handshake drifts from libp2p's spec | Noise | the libp2p-noise interop test |
| A mux lets one peer hold many streams cheaply | Mux | setup budgets per connection; per-stream accept bounds unchanged |
| A cross-carrier relay leaks an anonymous leg's peer to a clearnet leg | Relay | the I2P-only rule as a relay policy, with a test |
| A commons key gets reused as a graph key | Commons | a separate label, pinned by a test |
| Deleting the conversation crate breaks gemot and isocosm, which follow Murm's `main` | Cable | gemot and isocosm move first; the deleting commit names the commits that moved them |
| A host on several carriers keeps two sessions with one peer | Legs | one proved key per member per graph (D72), and a test with one peer on two carriers |
| Dropping the inner handshake admits on a weaker proof | Once | only a carrier that reports a proved peer takes the path; a test that a peerless carrier cannot |

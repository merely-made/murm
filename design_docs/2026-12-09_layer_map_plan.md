# Layer map: Murm as the glue

**Status (2026-12-10):** in progress. Supersedes `archive_docs/2026-12-09/2026-12-09_carriers_under_iroh_plan.md`, whose D3 carries over here unchanged and whose D1 and D2 are replaced by layer_map D1 and whose D4 layer_map D3 applies. Seven decisions ruled; question 8 open, blocking no step. Corrected on 2026-12-09 against source at `e531f0d` (Findings, second block). Step 1, Relay crate, landed on 2026-12-10; its second done-condition is shown only for the gemot tests that bind no iroh endpoint (Progress). Step 2, Cable, landed on 2026-12-10; its fourth done-condition is shown for isocosm short of feature `family-net`, which does not build against graphshell's `main` before or after the step (Findings). Step 3, Noise, landed on 2026-12-10; libp2p-noise completes the handshake with Murm's in both roles, and the tests that bind an iroh endpoint fail here as before it (no IPv6). Step 4, Mux, landed on 2026-12-10; its second done-condition holds in `NoiseListener` as written, but the `noise+tcp://` lane murm-sync, murm-holder and murm-resolve run is not `NoiseListener` and keeps one handshake per TCP connection (Findings). On 2026-12-10 the iroh carrier learned to bind IPv4 alone on a host with no IPv6 (Findings, *Mine, to be judged*), so the tests that bind an iroh endpoint run where the steps are built; steps 1 to 4 were run again with them (receipts). Step 5, Once, landed on 2026-12-10: a space host on I2P admits on its connection's one Noise handshake, and each end of a mux connection refuses a stream under an id its peer has used (Findings, *Mine, to be judged*). Step 6, Legs, landed on 2026-12-10: one space host takes several carriers that prove one key, refuses two keys, dials a peer first on the carriers that hold a route to it in the order a setting gives from their reported facts, and relays between sessions on different carriers (Findings, *Mine, to be judged*). Step 7, Relay, landed on 2026-12-10: `RelayService` takes a carrier per leg and carries a live stream from an iroh-only host to a Reticulum-only host through one holding both; carriers report what the other side learns (D7) on `carrier_context()` and every session, and the relay refuses a leg that hides this host beside one that shows its address unless its owner allows it, which keeps the I2P-only rule (Findings, *Mine, to be judged*).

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
| 4. Find peers or content with no address in hand | invitation routes (resolve's `Hint`: `peer:`, `noise+tcp://`, `i2p:`, `onion:`, `rns:`, D39, D40); p2panda topic discovery on iroh; Reticulum announces for public spaces (D41); mDNS | built; no public commons for now (D3) |
| 5. Bridge peers that share no carrier | operations: a member joined on two carriers forwards under D44. Live streams (calls, co-op): `RelayService` | built: one space host over several carriers forwards operations between them (phase Legs); a relay takes a carrier per leg for live streams (phase Relay) |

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

beside          no public commons for now (D3); public things are read under
                a key of their own (D4)
```

## One live-push path per link

iroh had two until 2026-12-10. `JoinedSpace` pushes live through `StreamSync` live mode and D44 relay on every carrier, iroh included. Murm's conversation crate also broadcast posts over iroh-gossip (`crates/murm/src/gossip_sync.rs`, 496 lines); step 2 deleted it.

The path is `StreamSync` live mode with D44 relay, on every carrier. iroh-gossip stays on iroh only as a `PeerSource` (`GossipPeers`, `crates/sync/src/space/peers.rs`), supplying neighbours, not carrying operations. The second path goes with the conversation crate (D2). Mark (2026-12-09): **"so, the cable stuff in murm, we definitely don't need that."** and **"like lxmf would be plenty"**.

LXMF is the bridge to Reticulum's own users, not the stack's message store: inside the stack, a space's log already is one.

## Identity across layers

Persona document D72 gives each personal graph its own author key and carrier key, under a label hashed from the graph id. Mark's **"i'm ok with one swarm key per device"** (2026-12-09) answered a question about one libp2p swarm over every carrier, which this map does not build. Reconciled:

- Carriers, authors and the door keep D72: a graph's host binds its graph's carrier key.
- The one-key-per-device answer carries over only to the public commons, if built. That key sits under a label of its own and is never a graph's key, so browsing the commons discloses no graph key. D4 settles it without a commons: a fresh key per session to read public things, a stable key per device to serve them.
- iroh relays and iroh's address lookup see whichever carrier key an endpoint binds. Per-graph keys keep those observers from linking graphs.
- A `ReticulumTransport` holds one identity, and so does a retinue `Endpoint`. A key per graph on Reticulum is an endpoint per graph today (Findings). D6 keeps that where a graph has an interface to itself, and puts a device alias on a shared radio.

## Relays compared

| | iroh relay | libp2p circuit relay v2 | Murm `RelayService` |
| --- | --- | --- | --- |
| Moves | encrypted QUIC packets, keyed by endpoint id | a stream, end to end Noise + yamux | a stream, under grants and pool budgets |
| Who can use it | iroh endpoints | libp2p nodes at both ends | Murm hosts in the pool |
| Default limits | none per circuit | 2 minutes, 128 KiB | owner-set budgets |
| Crosses carriers | no | yes, in principle | yes: a carrier per leg, under the rule of D7's fact (phase Relay) |

iroh's relay already covers reachability on IP. A libp2p relay would need libp2p at both ends of every circuit. So bridging live streams across carriers is Murm's relay with a leg per carrier (phase Relay), not circuit relay.

## Borrowed, not adopted

- **libp2p's Noise spec**, in our code on snow, checked against libp2p-noise (carriers_under_iroh D3, carried below).
- **The `yamux` crate**, standalone, on the stream carriers, so one handshake serves many streams to a peer.
- **Not multiaddr.** resolve's `Hint` grammar already names every carrier's route, and rust-multiaddr refuses unknown protocol codes (carriers_under_iroh Findings).
- **Not the swarm.** D3 takes no commons for now, and names the stack's own overlay as what a later one is built from.

## Phases

**Noise. libp2p's Noise spec (carriers_under_iroh D3, unchanged)**

`transport::noise` moves to `Noise_XX_25519_ChaChaPoly_SHA256` with the `NoiseHandshakePayload` in handshake messages two and three, 2-byte framing, on snow 0.10. The profile version moves; the BLAKE2b profile goes once its callers have moved. The protocol declaration after the handshake stays Murm's.

- Done when: transport-conformance holds libp2p-noise as a reference, and our handshake completes with it as initiator and as responder, then carries data both ways.
- Done when: Notochord's secure admission v2 still signs the handshake hash: `secure_admission_binding_preserves_carrier_and_binds_real_noise_facts` and `verified_facts_share_role_order_protocol_and_fresh_handshake_hash` pass on the new profile.
- Done when: the 14 setup-gate tests in `transport/src/security/tests.rs` pass on the new profile.
- Done when: no production code names the BLAKE2b suite.
- *Mine, to be judged:* the `NoiseHandshakePayload` is written and read by hand in `noise/payload.rs`, with no protobuf crate. This layer sends two fields and reads two, the identity key is a 36-byte message of two fields, and nothing in Murm's graph carries prost or quick-protobuf; prost would add a crate and its derive for four tags. The reader follows protobuf: it skips every field it does not read, `extensions` among them, and takes the last value of a repeated field. It refuses groups, field number zero, an overlong varint, a length past the end, an identity field of the wrong wire type, and an identity key that is not Ed25519, since a `PeerID` is one.
- *Mine, to be judged:* each handshake makes a fresh Noise static key with snow's `generate_keypair`, in place of today's key derived from the identity seed under HKDF. The spec permits a key per session and says one should not be stored; rust-libp2p's `Config::new` makes a new one each time. The identity key's signature over it is then fresh per session too. The test that pinned the derivation (`the_static_key_is_deterministic_and_domain_separated`) is rewritten to pin that two sessions under one identity show different static keys.
- *Mine, to be judged:* the profile becomes `mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519`, version 2, and `NoiseHandshakeFacts::handshake_hash` returns the 32-byte SHA-256 hash. Notochord's `SecureChannelFacts::is_valid` already takes a 32-byte binding.
- *Mine, to be judged:* the responder refuses a first message that carries a payload, as libp2p-noise's `recv_empty` does. The spec says the initiator must not send extensions there.
- *Mine, to be judged:* `crates/transport` builds snow with default features off and only what the suite uses (`std`, `use-curve25519`, `use-chacha20poly1305`, `use-sha2`, `use-getrandom`), so no BLAKE2b or AES-GCM suite can be built in production.
- *Mine, to be judged:* the reference is a Cargo integration test in `testing/transport-conformance` (`tests/noise_libp2p.rs`) on dev-dependencies, not a case in its `metadata.toml` runner, whose cases are known-answer vectors run without an async runtime. It pins libp2p-noise `=0.47.0`, the latest release on crates.io, and drives it through its `InboundConnectionUpgrade` and `OutboundConnectionUpgrade` over a tokio duplex pipe. The libp2p side writes and reads Murm's protocol frame after the handshake as application bytes.

**Mux. yamux on the stream carriers**

- Done when: two `I2pTransport` hosts open several streams on different ALPNs over one SAM stream and one Noise handshake.
- Done when: the same holds for `noise+tcp://`. That route is `NoiseListener`, which is not a `Transport` (Findings), so its mux lands in the listener.
- Done when: setup budgets apply per connection, and `AcceptedSession` facts per stream are unchanged.
- *Mine, to be judged:* after the handshake the dialler declares `/yamux/1.0.0`, libp2p's name for yamux, in Murm's protocol frame (a 2-byte length, then the name), and the listener refuses any other declaration at setup. yamux follows at once, and each stream's first bytes are its own protocol in the same frame, at most 512 bytes, as a stream's are today. A connection's handshake runs through the shared gate (`SetupGuard::noise_initiator` and `noise_responder`) with that name as the policy's protocol, so the declaration is checked where a service's is today. The Noise profile and its version stay as step 3 left them: the mux is what the declaration names, not a change to the handshake. No peer speaks the old wire, one handshake per stream, on I2P or `NoiseListener` (policy §3).
- *Mine, to be judged:* on a `Constrained` link (I2P) a connection holds at most 32 streams and grants them 8 MiB of receive window together, 32 times yamux's initial 256 KiB, so no stream's window grows past the spec's starting size; yamux 0.14 auto-tunes a stream's window up only within what that total leaves. At I2P's tens to hundreds of kilobits a second and multi-second round trips, 256 KiB already exceeds the bandwidth-delay product, so a larger window buys no throughput, only memory a peer can make us fill. Data frames are split at 4 KiB, not 16 KiB, so one stream's bulk does not hold another's frames for seconds. A link of another or unknown rate (`NoiseListener` reports none) keeps yamux's defaults: 512 streams, 1 GiB, 16 KiB. Murm opens at most three quarters of the stream limit on a connection and refuses the next open itself, because yamux 0.14 tears down the whole connection when an open passes the limit, and counts a dropped stream until its connection task has sent the stream's reset.
- *Mine, to be judged:* yamux sends no keepalive, and none is added. A connection ends when its carrier stream ends or fails, when yamux reports an error or a GoAway, when its transport or listener is dropped, or once it has carried no stream for 120 s on the dialling side and 240 s on the accepting side. The dialler closes first, so the side that usually opens streams is the one that closes; a stream the acceptor opens as the dialler's timer fires can still be lost, and reads as a reset. A `connect` that finds its peer's connection ended, or whose open on it fails, dials a new one, once. A carrier that goes silent without ending is not detected here: its streams fail at their own deadlines, and the connection stays in use until the carrier reports the end. I2P's streaming layer and TCP's retransmission timeout report one; a TCP peer gone with nothing in flight is the case left.
- *Mine, to be judged:* concurrent `connect`s to one peer take turns: the first dials, and each later one opens its stream on the connection the first made, or dials in turn if that dial failed. Two hosts that dial each other at once make two connections. Both are served; new streams go on the one the smaller `PeerID` (by its 32 bytes) dialled, on both sides, and the other carries the streams it has until it idles out. An inbound connection from a peer that already has a live one is served the same way. `NoiseListener` dials by address, so its turns are per address, and it reuses a connection for an address once that address's peer is known.
- *Mine, to be judged:* the setup gate counts connections. `I2pTransport` and `NoiseListener` each hold one gate for accepted connections and one for dialled ones, 16 pending setups each, with `SetupLimits::default()` but for the deadline: `HANDSHAKE_TIMEOUT` (60 s) on I2P, the default 10 s on TCP. A carrier stream that finds the accept gate full is dropped before any byte is read. `with_setup` replaces both gates and the limits. A stream takes no gate lease: it is bounded by its connection's stream limit, by its protocol frame's size and the setup deadline to send it, and by its protocol's queue of 16, as an I2P stream was before.
- *Mine, to be judged:* each stream carries its connection's `NoiseHandshakeFacts` (`MuxStream::handshake`): peers, roles and handshake hash, for step 5 to bind without reaching into the connection.
- *Mine, to be judged:* `NoiseListener::bind` takes the ALPNs it serves, as `I2pTransport::new` does; a stream on another is reset, and `accept_alpn` refuses an ALPN not listed. The free functions `connect_to` and `accept_from` go: they spoke one handshake per TCP stream, which no listener now answers (policy §3). The mux sits behind a feature `mux`, which `i2p-transport` turns on, so `noise` alone, as murm-sync's lane and the conformance workspace take it, builds no yamux.

**Once. One handshake where the carrier already proved the peer**

`SpaceHost::noise` runs Noise inside every carrier but iroh. On I2P that is a second handshake: `I2pTransport` already secures each stream with one. `SpaceHost::native` takes only iroh streams, because the gate's native mode does (Findings).

- Done when: a space host on `I2pTransport` admits on the carrier's own proof, with one Noise handshake per connection, and `space_converge` passes over I2P that way.
- Done when: a carrier that reports no proved peer (Reticulum) cannot take that path and still goes through Noise.
- Done when: the session's security facts on that path carry the carrier's handshake hash, so Notochord binds the same channel it does under Noise.
- *Mine, to be judged:* the gate's native mode takes any stream that implements `transport::security::NativeSecured`, a sealed trait: its supertrait sits in a private module, so no type outside `mere-transport` can implement it. Two do: `IrohStream`, from iroh's TLS exporter as before, and `MuxStream`, from its connection's verified Noise handshake. `NativeChannelFacts` keeps crate-private fields and no public constructor, so neither a peer's bytes nor a caller's code can make one; compile-fail doc tests pin both. `SetupGuard::native` stays a synchronous call that reads no byte: it runs no handshake and only checks the evidence the carrier already holds. It and `SpaceHost::native` keep their names, and their bounds widen from `IrohStream` to `NativeSecured`, so existing callers compile unchanged.
- *Mine, to be judged:* a mux stream's binding is per stream, as iroh's is, and its roles are the stream's. The facts name the stream's opener as initiator and its acceptor as responder: yamux gives the connection's dialler, who was the Noise initiator, the odd stream ids, so both ends tell who opened a stream from its id. A session's carrier binding names the session's dialler as initiator (`OutboundSession::proof_binding`), and Notochord's `MatchCarrierWhenPresent` requires the secure initiator to equal it, so the connection's roles would fail every session the connection's acceptor opened. The binding is SHA-256 over the profile `mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519/yamux-stream` and its version 1, the connection's 32-byte handshake hash, the yamux stream id (4 bytes, big-endian) and the stream's protocol, with the profile and protocol length-prefixed as in iroh's exporter context. Notochord gets that digest as `SecureChannelFacts`' handshake hash, under that profile.
- *Mine, to be judged:* what that choice lets a peer replay, and what closes it. A Notochord hello signed for one stream does not verify on another stream of the same connection, on another connection, for another protocol, or toward another responder. Only the two ends of a connection can write on its streams, since Noise encrypts and authenticates every frame, so no third party can replay a hello. What yamux 0.14 leaves is the opener itself: it refuses a new stream whose id is still open, but takes one under the id of a stream both ends have closed and dropped, so a dishonest opener could present a hello of its own again, after the first session ended, on the same connection, protocol and responder. It matters where the hello's signer is not the opener's own software (Notochord's `BoundChannelApplicationProof`, a subject's consent to one channel); no Murm path runs a Notochord hello on a mux stream today. Each end of a connection now refuses it for the streams the other opens: it keeps the next id above every inbound id seen, and the lower ids of the peer's parity not yet seen, as ranges. A stream under a fresh id is taken, and the ids it skipped join the unseen; one under an unseen id is taken and leaves them; any other is dropped, which resets it. Unseen ids exist because an honest peer's ids can arrive out of order: yamux assigns an id at open and sends it with the stream's first frame, and the connection sends its streams' frames in whatever order it takes them. A connection keeps at most 1,024 unseen ids; past that the smallest count as used, so its memory is bounded and a jump to the last id costs what a small one does. An honest Murm peer is refused only if more than 1,024 of its ids are unseen at once above one whose first frame is still on its way. It holds at most 384 streams open on a connection (three quarters of yamux's 512), so the rest would be opens it gave up before their first write, whose ids never arrive. iroh needs none of this, since QUIC never reuses a stream id. The other choice, the connection's hash alone, would let that opener present one hello on every stream of its connection at once, and would give every session on a connection one binding, where under `SpaceHost::noise` each had its own.
- *Mine, to be judged:* `SpaceHost::native` takes any carrier whose `Stream` implements `NativeSecured`. After an inbound session it waits for the dialler to close the connection only when the stream is an `IrohStream`, found at run time through `Any` so no iroh type enters the bound; a mux stream's session ends with its stream, and its connection follows the mux's idle rule.
- *Mine, to be judged:* a carrier that reports no proved peer is refused at compile time. `ReticulumStream`, and the memory carrier's `DuplexStream`, do not implement `NativeSecured`, and nothing outside `mere-transport` can make them. A test in `space_converge` checks that at compile time, and Reticulum's line still runs `SpaceHost::noise`.
- *Mine, to be judged:* on the native path a space host on I2P proves its carrier key, as one on iroh does, so `space_converge`'s I2P line names Bo by its carrier id with no session key beside it. Under D72 a graph's carrier key is the key that proves itself on either path.

**Legs. One space host over several carriers**

D44 relays between the sessions of one lane, and a `SpaceHost` holds one carrier. A member on iroh and on Reticulum therefore holds two hosts, and an operation that arrives on one is stored without being pushed on the other (Findings). `host.rs` already hides its carrier behind `Dialer`.

- Done when: one `SpaceHost` takes several carriers, accepts on each, and dials a peer on a carrier that holds a route to it.
- Done when: `space_converge` has three hosts in a line, iroh only, both, Reticulum only (Reticulum over TCP), and they converge on prior history and on a live operation relayed through the middle.
- Done when: a peer reachable on two carriers holds one session, and which carrier it keeps follows carrier facts under a setting.
- Holds only where a member proves one key on every carrier. D72's one carrier key per graph gives that; a carrier bound to another key would show the lane two peers.
- *Mine, to be judged:* one host with several carriers, not two hosts with the app forwarding through `JoinedSpace::publish`.
- *Mine, to be judged:* a host of several carriers is built by `SpaceHost::builder()`, which takes each carrier the way the one-carrier constructors do: `.native(carrier)` for a carrier whose streams carry their own proof (iroh, I2P), `.noise(carrier, key)` for one that proves no peer (Reticulum). Each carrier is a leg: its own accept loop on `murm/sync/v1`, its own security profile and its own stream type, erased behind one trait inside the host, as `HostInner` erases its one carrier today. The legs share the host's lane table, its setup gate (16 sessions in setup across every leg, as the clones of a `SyncLane` share theirs) and its count of sessions at a door. `build()` starts every accept loop. `SpaceHost::native` and `SpaceHost::noise` stay as they are, each a host of one leg, so no caller changes.
- *Mine, to be judged:* a leg proves the Noise key it is given on a Noise leg, and its carrier's own key on a native leg. `build()` refuses a host whose legs prove two keys (`SpaceHostError::KeysDiffer`), and one with no leg (`SpaceHostError::NoCarrier`), before any accept loop starts. On a Noise leg the carrier may be bound to another key (D6's alias); what counts is the key proven inside. So a member on iroh and Reticulum binds both carriers from the graph's carrier key and gives the Reticulum leg that key for Noise. Its carrier ids then agree as well: iroh's and Reticulum's `PeerID` are each the public half of the key the carrier was built from.
- *Mine, to be judged:* a `SpacePeer` and a `PeerEvent` say nothing about carriers, and neither changes. A `SpacePeer` names whom to reach: the id a carrier dials and the key to prove. Where a route to it lies is each carrier's own knowledge (an iroh address or lookup, a Reticulum announce or route, an I2P ticket), which the directory and the owner already give each carrier. Where a member proves one key on every carrier its id is the same on each, so one `SpacePeer` serves every leg. A carrier bound to another key makes a `SpacePeer` of its own with the same `key`, and the lane's wait on a peer's proved key keeps the two from holding two sessions. `PeerEvent::Down` stops redialling the peer on every leg: a source speaks for a peer, not for one of its routes. The other choice was a carrier field on `SpacePeer`. Nothing outside Murm builds one by literal, but every source would then have to name a leg of a host it cannot see.
- *Mine, to be judged:* `Transport` gains `holds_route(&self, peer) -> Option<bool>`, `None` by default: `Some(true)` when the carrier knows a way to the peer now, `Some(false)` when it knows none and a dial would only wait, `None` when it cannot tell. Reticulum answers from its announces and routes, since a dial to a peer it knows neither way waits out the whole connect timeout. The memory carrier answers from its routes. iroh says `None`, since address lookup finds a peer as it dials, and I2P says `None`, since a connection the peer dialled serves a dial with no ticket; both fail at once where they hold nothing.
- *Mine, to be judged:* a dial ranks the legs and tries them in turn, going to the next when one fails, and the session runs on the leg that answered. Legs whose carrier says `Some(false)` go last, not out, so a host of one Reticulum leg still waits for an announce as it does today. The others are ranked by the setting over each carrier's `carrier_context()`, read before the dial, since the choice comes before any session. Legs the setting ties keep the order the owner gave them.
- *Mine, to be judged:* the setting is `CarrierPreference`, held by the host, given at build and changed with `SpaceHost::set_preference` at any time. It governs every dial after the change; a live session runs on. `UnmeteredFirst`, the default, puts unmetered before metered, then faster before slower. `FastestFirst` puts faster before slower, then unmetered before metered. An unknown fact sorts between the known ones: an unknown `metered` after `Some(false)` and before `Some(true)`, and an unknown rate after `Broadband` and before `Constrained`. A carrier that knows it is slow says so (Reticulum with a packet interface, I2P), the carriers that say nothing today are IP carriers, and `StreamSyncLimits::for_carrier` already sizes an unknown rate as broadband. The default is unmetered first because a space syncs in the background, unasked, and should not spend what costs its owner money or quota while a carrier that costs nothing can carry it; catch-up and live mode converge on any carrier, only slower. `FastestFirst` is for an owner who would rather pay than wait. No carrier reports `metered` today, so the two orders differ only where a carrier, or the owner's wrapper of one, does.
- *Mine, to be judged:* how the setting and the tie-break compose. Which end's dial survives is the tie-break's, as now: when both ends dial, each keeps the session the smaller peer id dialled. Which carrier that session runs on is the setting of the end that dialled it. The accepting end never refuses or replaces an inbound session for its carrier, so its own setting governs only its own dials, and the two ends cannot disagree: the rule is the same at both, and a session's carrier is a fact of the session. A live session is not moved when a better carrier comes back: it runs until it ends, and the next dial follows the setting. Moving it would be a second dial racing the tie-break.
- *Mine, to be judged:* `JoinedSpace::sessions()` lists each peer the space holds a live session with, beside the `IngressContext` of that session: the accepted session's ingress, or the dialled session's outbound context. It is how a test, or an owner's status view, sees which carrier a session runs on.
- *Mine, to be judged:* no wire changes. Each leg speaks `murm/sync/v1` with the lane key inside the secured session as before. Relay is D44's, between the sessions of one lane, whichever leg each runs on.
- *Mine, to be judged:* the setting's test needs carriers whose facts differ, and neither iroh nor Reticulum over TCP reports a rate or `metered`. It wraps each in a test carrier that reports them (iroh as metered broadband, Reticulum as unmetered constrained) and passes everything else through.

**Relay crate. Move the relay out of the conversation crate (D2)**

`RelayService`, its budgets and `Admission`/`Credentials` live in `crates/murm` beside the cabal code, and gemot builds on them (Findings).

- Done when: a crate `murm-relay` holds `relay/`, `Admission` and `Credentials`, with the wire protocol names unchanged, and `crates/murm` has no `relay` or `relay-i2p` feature.
- Done when: gemot's relay host, its three relay test modules and its `relay-pool` example build and pass against `murm-relay`.
- *Mine, to be judged:* the crate is flat. `crates/relay/src/lib.rs` is the old `relay.rs`, the six files of `relay/` sit beside it unchanged, and `Admission` and `Credentials` live in `admission.rs`, exported at the root. So `murm::relay::X` becomes `murm_relay::X`, `murm::relay::i2p::X` becomes `murm_relay::i2p::X`, and `murm::{Admission, Credentials}` becomes `murm_relay::{Admission, Credentials}`.
- *Mine, to be judged:* `murm` does not re-export `Admission` and `Credentials`. A caller of `SessionLane` names them from `murm_relay`; the only one is `crates/murm/tests/session_lane.rs`, and step 2 deletes the crate (policy §3).

**Relay. Murm's relay across carriers**

- Done when: `RelayService` takes a carrier per leg, and a live stream bridges an iroh-only host and a Reticulum-only host (Reticulum over TCP) through one host holding both.
- Done when: the I2P-only rule still holds: a relay with one leg on I2P refuses a clearnet leg unless its owner allows it.
- `relay/i2p.rs` is a second relay on raw SAM sessions with protocol names of its own, there because `RelayService` was fixed to iroh (Findings). It stays as it is in this phase.
- Done when: a carrier reports what the other side learns through `Transport::carrier_context()` (D7), and the relay's rule reads that from each leg.
- *Mine, to be judged:* `RelayService<E, T>` is generic over the entry leg's carrier and the target leg's, each a `RelayLeg<C>`: `RelayLeg::native(carrier)` for a carrier whose streams carry their own proof (iroh, I2P), `RelayLeg::noise(carrier, key)` for any other (Reticulum), as the space host's legs are chosen (phase Legs). The native constructor takes the carrier only where `C::Stream: NativeSecured`, so a carrier that proves no peer cannot take it, at compile time. A leg keeps its security as a function pointer chosen in that constructor, so the service names no stream type beyond `E::Stream` and `T::Stream`, and the two meet only in the pump, which is already generic over two streams. `RelayService::bridge(pool, targets, legs, device, flow, setup)` takes the two legs in a `RelayLegs`. `RelayService::new(pool, targets, carrier, device, flow, setup)` stays, one carrier for both legs, widened from `IrohTransport` to any carrier whose streams prove their peer, so gemot compiles unchanged; both type parameters default to `IrohTransport`. Budgets, grants, the pump and the request and ready frames do not change.
- *Mine, to be judged:* what each leg runs. A native leg is today's: the gate's native mode on the carrier's evidence, then Notochord secure v2 over that binding. A Noise leg runs Noise as the relay's key inside the carrier's stream through the shared gate (`SetupGuard::noise_responder` on the entry leg, `noise_initiator` on the target leg), then Notochord secure v2 over Noise's handshake hash, as `I2pRelayChannel` does. Its admission facts are the carrier's own, the accepted session's facts and the outbound session's binding, so a Reticulum link id enters the binding; `i2p.rs` writes `CarrierKind::Other` because a raw SAM stream reports nothing, and a `Transport` does. On a Noise target leg the key the target must prove is `RelayTarget::peer`, the id the carrier dials: under D72 a graph's carrier key and the key it proves are one. A target on a carrier bound to an alias (D6) proves a key `RelayTarget` does not carry; adding one is a field gemot's literal would have to name, and is left to the Radio keys phase. `RelayChannel`'s `connect`, `accept` and `open` keep taking iroh: gemot passes them an `&Arc<IrohTransport>`, which reaches `&IrohTransport` by deref and would not reach a generic carrier. `connect_on`, `accept_on` and `open_on` take a `RelayLeg` and serve a client or recipient on any carrier, secured as the leg is.
- *Mine, to be judged:* no wire changes. Over iroh every byte is as before. On a Noise leg the bytes are those the gate writes for any Noise service: the handshake, the protocol frame naming `murm/relay/stream/v1` or `murm/relay/recipient/v1`, then the same Notochord hello and the same request and ready frames. No peer spoke the native relay on any carrier but iroh before this phase, so none changes what it speaks.
- *Mine, to be judged:* the fact's type is holder's `Resolution`, moved to `mere-transport` (`transport::Resolution`) with its three values in the same order, worst first. holder takes it from there and re-exports it, so `murm_holder::Resolution` keeps its path, and keeps `CarrierClass` and `CarrierClass::resolution()` as its own list (D7), since `NoiseTcp`, `Onion` and `InProcess` have no `Transport`. `IngressContext` gains `resolution: Option<Resolution>` and `with_resolution`. Two types would be the same three values under the same meaning, one kept in step with the other by hand. The field is public, as the others are; the one struct literal outside Murm, knot-editor's test carrier, uses `..IngressContext::bare(..)` and compiles unchanged.
- *Mine, to be judged:* a carrier reports the most the other side of a session may learn about this end. iroh says `NetworkAddress` (`IngressContext::iroh()`, so the overlay's wrappers say it too), I2P `Hidden`, the memory carrier `Hidden`, since an in-process pair has no network, as holder says of `InProcess`. Reticulum says `NetworkAddress` when it holds a TCP interface, client or server, and `MeshPseudonym` when it holds none: the far end of a TCP connection sees this end's address, and the carrier cannot tell whether a session's peer is that end or a node past it. holder's class says `MeshPseudonym` for every Reticulum route; holder keeps that. `IngressContext::noise()`, Noise over TCP, says `NetworkAddress`; `in_process()` says `Hidden`; `webrtc()` says nothing, since what a WebRTC peer learns depends on an ICE policy the context does not hold; `bare()` and the default `carrier_context()` say nothing.
- *Mine, to be judged:* the rule. A relay refuses when one leg may hide its peer and the other may show an address: one says `Hidden` and the other `NetworkAddress`. `None` is unknown and counts as either, so it is never read as the value that passes. `MeshPseudonym` bridges to every value, and to an unknown; two unknowns are refused. `bridge()` reads each leg's `carrier_context()` and refuses to build (`RelayError::HiddenToAddress`). `serve` reads again per flow: before it dials the target, the entry session's ingress (its carrier's report where the session reports none) against the target carrier's report; after, the target session's context. A refused flow ends before its ready frame, so no byte crosses.
- *Mine, to be judged:* the owner's allowance is a setting on the relay's legs, `RelayLegs::allow_hidden_to_address`, off by default and fixed for the service's life; a new service takes a new setting. `RelayService::new` reads no rule: one carrier on both legs shows every peer the same face, so there is no second face to link.
- *Mine, to be judged:* where the I2P-only rule lives. Before this phase it was in types: `I2pRelayService` holds one `I2pSession` for both legs and takes only `I2pRoute` targets (`crates/relay/src/i2p.rs:158-193`), and `RelayService` held one `IrohTransport`, so no native relay had an I2P leg. Once a native relay takes any carrier per leg, the types no longer say it, and the rule above does: I2P reports `Hidden`, and every clearnet carrier `NetworkAddress`. `I2pRelayService` stays as it is and keeps its rule by type.
- *Mine, to be judged:* the relay's carrier tests sit behind two features of `murm-relay`, `reticulum` and `i2p-transport`, each naming `mere-transport`'s feature of that name, so `cargo clippy --workspace` builds no carrier it did not before. `i2p` keeps naming `transport/i2p` alone, so gemot's graph gains no yamux.

**LXMF. A comms adapter**

- Done when: `mere-comms` has an LXMF adapter beside Misfin's, backed by outrider, and a message round-trips with stock LXMF 1.3.2.

**Cable. Retire the conversation code (D2; after Relay crate)**

- Done when: gemot's `crates/commons` tests no longer take `CabalId`, `CabalKey` or `CabalKeyring` as fixtures.
- Done when: isocosm's `isonetry` no longer imports `murm::CabalMembership`.
- Done when: `crates/murm` (cabals, `gossip_sync.rs`, `SessionLane`, `mere/cable/v1`), `mere-comms`' `murm-adapter`, the comms model's `Murm` protocol kind and the pane's cabal ticket are gone.
- Done when: gemot, isocosm, turnstone and graphshell build on their `main` against Murm's.
- *Mine, to be judged:* gemot's protected-drop test takes a `FixtureProtector` of its own in `crates/commons/src/chat/tests.rs`: XChaCha20-Poly1305 from `p2mere-encryption`, which `commons-spine` already depends on, under one fixed key. The drop it writes stays sealed and bound to the codec's associated data, as under `CabalKeyring`, with no new dependency.
- *Mine, to be judged:* `CommsPane::set_identity` takes the Misfin address alone. The comms tests that used `ProtocolKind::Murm` as a second protocol take `CommonsChat`, the kind left that names a group conversation, so the test that asks for an unregistered `Lxmf` keeps it unregistered.
- *Mine, to be judged:* `mere/cable/v1` in `crates/transport` becomes `murm/sync/v1`, murm-sync's `SPACE_SYNC_PROTOCOL`, so the Reticulum mapping test pins `murm.sync.v1`, a destination hosts bind today.

**BLE. A stream carrier on `Transport` (D1)**

A `Transport` over BLE L2CAP connection-oriented channels, with libp2p Noise and yamux, written without reading iroh-ble-transport's AGPL source.

- Done when: two hosts with no IP open a secured session over BLE alone, and `StreamSync` converges a space over it, catch-up and live.
- Done when: several ALPNs share one L2CAP channel and one handshake.
- Done when: the BLE carrier reports carrier facts (murm_under_p2mere D5, layer_map D7).
- Done when: it binds an unassociated key made at each start (D6).

**I2P. Stays a stream carrier (D1)**

`I2pTransport` stays on SAM STREAM through emissary; the Mux phase gives it one handshake per peer. truchman needs no datagram sessions.

- Done when: the Mux phase's I2P done-condition holds.

**Radio keys. Several graphs on one radio carrier (D6)**

Alone on a carrier, a device alias works today: `SpaceHost::noise` proves the graph's key inside whatever identity the carrier binds, and the door judges the key proven inside (Findings). What is missing is sharing: a host proves one key and accepts `murm/sync/v1` once per carrier, so two graphs cannot use one carrier.

- Done when: two graphs on one device share one carrier bound to an unassociated key, and each graph admits only a peer that proves that graph's listed carrier key.
- Done when: a peer of one graph that dials the device is shown nothing that names the other.
- Done when: on Reticulum a setting per graph picks an endpoint of its own or the shared alias, and defaults to its own where the graph has an interface to itself.
- *Mine, to be judged:* the graph's key proves itself by Noise inside the link, as now. Notochord's `BoundChannelApplicationProof` at the door would remove that second handshake, and is not in this phase.
- *Mine, to be judged:* a dial names the graph it wants inside the carrier's own encryption, before the device proves any key. On a carrier several graphs share, the dialler's first 32 bytes on the stream are the graph's frame: BLAKE3 over `murm/sync/shared-carrier/v1`, a zero byte, and a 32-byte value its host is given for the graph. Noise follows on the same stream, as on any Noise leg, then the protocol frame and the lane name as before. On Reticulum the bytes ride a link, which is encrypted to the destination's identity, here the alias, under a fresh ephemeral key, and whose proof the alias signs; on a stream carrier they ride inside the connection's outer handshake, as a stream's protocol name does. The device reads the frame, hands the stream to the host that holds that graph, and that host runs Noise proving the graph's carrier key. A frame no host holds closes the stream with no reason, as a lane the host does not hold does. The frame is as private as the carrier's encryption: Reticulum links, iroh, and I2P's and every mux stream encrypt; the memory carrier does not, and serves tests.
- *Mine, to be judged:* not a destination per graph. The other answer was a destination per graph on the alias, `murm.sync.v1.<value>` hashed with the alias identity, so the name never crosses in clear. But the alias announces every destination it registers each period (one period for all, no way to leave one out) and answers a path request for each, so anyone in range hears each graph's destination hash and can count them. An announce carries the identity a link request needs, so anyone who heard one can open a link to that destination without its name, and Noise XX's responder proves its static key in message two to whoever starts the handshake: a listener would be shown every graph's carrier key on the device. With the frame inside the link the alias announces one destination, `murm.sync.v1`, however many graphs share it, and a graph's key is proven only to a dialler that named the graph. No retinue change is needed: one endpoint, one destination.
- *Mine, to be judged:* the value is the host's, made from the graph id under a context of the host's own, as D72's label is under another, so only those who know the graph id can compute the frame: the graph's members and anyone holding an invitation to it. Murm takes it as 32 bytes (`SpaceHostBuilder::graph_name`) and hashes it again under its own domain before it goes on the wire. Not taken: the frame from the graph's carrier key, which needs no new input. A D72 device document lists every graph's carrier key under hidden labels, so anyone shown that document, members of the device's other graphs among them, could compute every graph's frame; and on iroh a graph's carrier key is its endpoint id, which relays and address lookup see.
- *Mine, to be judged:* what an observer of the link sees on Reticulum: the alias's announce of one destination (the alias identity, the name hash of `murm.sync.v1`, no app data), a link request to it, the link id, and the sizes and times of encrypted packets. A dial to a shared carrier sends 32 bytes more before Noise than a dial to a graph's own endpoint, so an observer can tell the two kinds of dial apart. It does not see which graph, how many graphs the alias serves, any graph's carrier key (XX sends both static keys encrypted), the lane, or the documents at the door.
- *Mine, to be judged:* what a member of graph A can learn about graph B by dialling the device: nothing it did not bring. With A's value it is shown A's carrier key on the device and, at A's door, the documents A's gate offers. Any other frame closes the stream exactly as a frame for no graph does, so the dialler cannot tell whether the device holds other graphs or how many. B's frame would open B, but making it takes B's 32-byte value, which A's member does not hold. D6's cost stands only where the alias itself is shown: two invitations that name the alias's route show that their graphs share a device. Graph B's members, key and documents reach A's member only through what B's own hosts or the device's documents give out (Findings).
- *Mine, to be judged:* sharing is between hosts. Each graph keeps its own `SpaceHost`, proving one key; step 6's `KeysDiffer` refusal is unchanged. A `SharedCarrier` holds one carrier and the one accept loop on `murm/sync/v1` for every graph on it: it reads each stream's frame under the carrier's setup deadline, with at most 16 streams waiting for theirs (a stream that finds 16 waiting is dropped before any byte is read), and hands the stream to the host registered under that frame. `SpaceHostBuilder::shared(&carrier, key)` adds a Noise leg on it; `build()` registers the leg under its host's `graph_name` and refuses a host with a shared leg and no name (`SpaceHostError::NoGraphName`) or with a name another live host holds on that carrier (`SpaceHostError::GraphNameTaken`). The shared carrier is carrier-neutral, so BLE and a shared I2P carrier take the same type; on I2P its graphs' legs run Noise inside the mux stream, since the connection proves the alias.
- *Mine, to be judged:* when a dial sends the frame. A Noise leg sends it when its host has a `graph_name` and the peer's carrier id is not the key the peer must prove: under D6 a carrier bound to another key than the graph's is the alias. Where carrier and key are one (a graph's own endpoint, every native leg) or no key is expected (a public space found by its announce), the dial is as before. A host given no `graph_name` is as before everywhere, so a lone graph on an alias still serves `murm/sync/v1` with plain Noise and no peer that exists today sends or reads different bytes. All of a graph's hosts are given the same value, since each makes it from the graph id; a host that is given none cannot reach a device of its graph that shares its carrier, and the dial fails as one to a wrong key does. A host that binds its carrier to one key per graph and proves another key per device (turnstone's place sync, persona document D101) would read as an alias under this rule; it does not run a `SpaceHost` (Findings).
- *Mine, to be judged:* the setting. `RadioEndpoint`, `Own` or `SharedAlias`, lives in `crates/sync/src/space/radio.rs` (feature `reticulum`), in a `GraphRadio` the host keeps per graph beside the graph's other settings; it serializes as `own` or `shared_alias`. A host states that a graph has an interface to itself by listing it in that graph's `GraphRadio` and not under the alias: a TCP interface (`GraphRadio::interface`), or a packet interface the host will attach to the graph's endpoint (`GraphRadio::packet_interface`), since a radio's driver is the host's. Unset, the setting is `Own` where the graph has an interface of its own and `SharedAlias` where it has none. `GraphRadio::bind` binds an endpoint from the graph's key with that graph's interfaces alone and `murm/sync/v1`, from a builder the host starts with the graph's key and its own options, or returns the device's alias; `SpaceHostBuilder::radio` takes either. A graph set to the alias does not bind its own interfaces; one set to its own endpoint with no interface of its own gets an endpoint the host must attach an interface to. The alias is the host's: an unassociated key kept across starts (D6), bound once with `ReticulumTransport::builder_for`, the device's shared interfaces and `murm/sync/v1`, and wrapped in a `SharedCarrier`. Graphs join it after it is bound, since its one destination does not change with them.
- *Mine, to be judged:* announces. A graph's own endpoint announces `murm.sync.v1` under its carrier key, as today, to anyone on its interfaces. The alias announces `murm.sync.v1` under the alias identity once a period, whatever the number of graphs, to anyone on the shared interfaces: it says a device that serves Murm sync is there, and names no graph.
- *Mine, to be judged:* the step 7 gap, a relay target bound to an alias, has an answer in this design and is not built: such a target needs the key it proves and its graph's frame beside the alias's id, and the relay sends the frame before Noise on its target leg. A relay given a frame can select that graph on that device afterwards, so a target that wants this hands it out as it hands out a route.

**Reading key. A key of its own for public things (D4)**

- Done when: Findings say which key a host binds today to read a public release or a public space.
- Done when: that host binds a key made for the session and listed in no document, and two sessions bind different keys.
- Done when: a host serving public things binds one key per device under a commons label, and a test pins that it is never a graph's key.

**Commons.** Not built (D3).

## Work order

For an agent building the phases above with Mark out of the loop. The steps are a route found by reading the code at `e531f0d`, not a ruling. Where the code disagrees with a step, the code wins and the difference goes into Findings.

### Rules

- Read `DOC_README.md`, `DOC_POLICY.md` and this plan first, and this plan again before each phase.
- Push to `main`. Open no pull request. Put no AI attribution in a commit or a file (`CLAUDE.md`).
- Each phase lands as its own commits, with its tests. After each: a Progress line here, Findings for what the code taught, and run evidence in `archive_docs/receipts/2026-12-09_layer_map_plan_receipts.md` (policy §8).
- The commit hooks are `house line-ceiling` (600 lines a source file), `cargo clippy --workspace --all-targets` and `house convergence`. `house` installs with `cargo install --git https://github.com/merely-made/eidetic house`. No `Cargo.lock` is tracked.
- Carrier tests sit behind features. murm-sync's are `reticulum` and `i2p`; each crate's `Cargo.toml` lists its own. A phase is not done on the default features alone.
- gemot, isocosm, turnstone and retinue follow Murm's `main` by git. A change they need is a commit in their repository, pushed to their `main`, in the order the phase gives.
- Stop and ask Mark, leaving the tree as it builds, when: a step needs an open question answered; a done-condition cannot be met as written; a change would alter a wire format this plan does not name; a new dependency fails `house convergence` or `deny.toml`.
- Question 8 is open as of 2026-12-10 and no step rests on it. Answer none that comes up: a new one stops the work that rests on it.
- A design choice a step leaves open is written here as *Mine, to be judged* before the code that rests on it.

### Order

| Step | Phase | Needs | Why here |
| --- | --- | --- | --- |
| 1 | Relay crate | nothing | frees the relay from code that is about to go |
| 2 | Cable | step 1; gemot and isocosm commits | removes `SessionLane`, a Noise caller, before Noise changes |
| 3 | Noise | nothing | every later stream phase builds on the new profile |
| 4 | Mux | step 3 | same files |
| 5 | Once | step 4 | I2P's connection proof is what the host admits on |
| 6 | Legs | nothing; easier after step 5 | job 5 for operations |
| 7 | Relay | step 1 | job 5 for live streams |
| 8 | LXMF | nothing | job 3b; can run at any point |
| 9 | Radio keys | step 6, same host code | D6 on Reticulum, ahead of BLE |
| 10 | Reading key | a look first | D4 |

Not in this order: BLE, which needs two radios to prove. Commons and discovery on the stream carriers are not built (D3, D5).

### Step 1. Relay crate

Read: `crates/murm/src/relay.rs`, `relay/`, `session_lane.rs:95-140`, `crates/murm/Cargo.toml` features; gemot `crates/gemot/src/moot/relay/` and `crates/gemot/Cargo.toml:33-51`.

- Add a workspace member `crates/relay`, package `murm-relay`, with a feature `i2p` in place of `relay-i2p`. Move `relay.rs`, `relay/` and the `Admission` and `Credentials` structs into it. The protocol names and the bytes on the wire stay as they are.
- `crates/murm` takes `Admission` and `Credentials` from `murm-relay` for `SessionLane` until step 2 removes it. Its `relay` and `relay-i2p` features go.
- In gemot, `murm::relay::*`, `murm::relay::i2p::*` and `murm::{Admission, Credentials}` become `murm_relay` paths, and the features `relay-pool-native` and `relay-pool-i2p` name the new crate.

### Step 2. Cable

Read: `crates/comms/Cargo.toml:24,32,40`, `comms/src/murm_adapter.rs`, `comms/src/pane.rs:133-135,248-257`, `comms/src/model.rs:19-29`; gemot `crates/commons/src/chat/tests.rs`; isocosm `crates/isonetry/src/campaign_secrets.rs`.

- gemot: give `chat/tests.rs` fixtures of its own in place of `CabalId`, `CabalKey` and `CabalKeyring`. Stop if a test depends on cabal behaviour and not only on borrowed key types.
- isocosm: `CampaignSecretMembership::capture` takes the channel, members and revision directly, and `campaign-murm` drops `dep:murm`. What supplies a campaign's audience once cabals are gone is isocosm's question: change no field or name beyond that, and record the question in isocosm's own plan. Stop if any caller builds the membership from a running cabal.
- Murm: delete `crates/murm`, `comms/src/murm_adapter.rs`, the `murm-adapter` feature and its dependency, the workspace member, the two `crates/murm` exceptions in `line-ceiling.toml`, and the `crates/murm` row in `README.md`. `ProtocolKind::Murm` and the pane's `cabal_ticket` go too; turnstone's `ports/graphshell` builds the comms model, so check it builds and commit there if it does not.
- `mere/cable/v1` lives on as an example name in doc comments and tests in `crates/transport` (`alpn.rs:15`, `lib.rs:23,146-163`, `accepted.rs:265-313`, `reticulum_transport.rs:36`). Rename those to a protocol that still exists.
- `GossipPeers` (`crates/sync/src/space/peers.rs:108`) stays: gossip keeps supplying neighbours.
- The deleting commit names the gemot and isocosm commits that came off the crate.

### Step 3. Noise

Read: carriers_under_iroh D3 in `archive_docs/2026-12-09/`; libp2p's Noise spec (`github.com/libp2p/specs`, `noise/README.md`); `crates/transport/src/noise.rs`, `noise/{facts,keys,stream}.rs`, `security.rs`, `notochord.rs`.

- The suite becomes `Noise_XX_25519_ChaChaPoly_SHA256` (`noise.rs:104`), with 2-byte big-endian length framing and the `NoiseHandshakePayload` in messages two and three: the identity key, and its signature over `noise-libp2p-static-key:` followed by the Noise static key. Take the field encodings from the spec, not from this line.
- The handshake hash still goes out to Notochord, and `NOISE_PROFILE_VERSION` moves.
- The protocol name sent after the handshake stays Murm's own frame.
- The reference test goes in `testing/transport-conformance`, which is its own workspace, so libp2p-noise stays out of Murm's dependency graph. It dials our responder and answers our initiator.
- No peer speaks both profiles (policy §3). The BLAKE2b code goes in the same phase.

### Step 4. Mux

Read: the `yamux` crate (`https://crates.io/crates/yamux`); `crates/transport/src/i2p_transport.rs`; `noise.rs:380-472`.

- One connection per peer: SAM stream, then Noise, then yamux. `connect(peer, alpn)` opens a yamux stream on the live connection, or dials one first. Each stream's first frame names its protocol, as a stream's does today.
- The accept side drives yamux per connection and routes each inbound stream to its protocol's queue, as `I2pTransport` routes SAM streams today (`i2p_transport.rs:234-260`).
- A session's proved peer comes from its connection's handshake. Setup budgets count connections.
- `NoiseListener` gets the same, and its `parked` list goes.
- *Mine, to be judged:* yamux's window sizes on a `Constrained` link.

### Step 5. Once

Read: `crates/transport/src/security.rs:45-52,551-570`; `crates/sync/src/sync_lane/spaces.rs:146-213`; `crates/sync/src/space/host.rs:56-175`.

- The gate's native mode takes any stream that carries its own security evidence, not only `IrohStream`. A `NoiseStream` supplies it from the facts its handshake produced.
- `SpaceHost::native` takes any carrier whose streams do. Keeping a connection open until the dialer closes stays an iroh matter (`host.rs:60`).
- A carrier that reports no proved peer cannot be given to `SpaceHost::native`. Make that a compile error if the types allow, a refusal at construction if not.
- `space_converge`'s I2P hosts move to the native path (`tests/space_converge.rs:219-221`). Reticulum's stay on Noise.

### Step 6. Legs

Read: `crates/sync/src/space/host.rs`, `space/lane.rs`, `space/peers.rs`, `joined_space.rs`; murm_under_p2mere D42 to D45.

- `lane.rs` is at the line ceiling. Split it before adding to it.
- Write the design here first, as *Mine, to be judged*: how a host is built from several carriers; how a dial picks one when a peer has routes on two; what a `SpacePeer` and a `PeerEvent` say about which carrier a route is on.
- Every carrier in one host proves the same key. A host given two keys refuses to build.
- Which carrier a doubly reachable peer keeps follows `IngressContext` facts (rate, metered) under a setting, never a carrier's name.
- The test is a fourth case in `tests/space_converge.rs`: iroh only, both, Reticulum only.

### Step 7. Relay

Read: `crates/relay/src/session.rs` (after step 1), `channel.rs`, `pump.rs`, `budget.rs`; the Relays compared table above.

- `RelayService` takes a carrier for the entry leg and one for the target leg, in place of one `Arc<IrohTransport>` (`session.rs:167`). Budgets and grants do not change.
- Land the iroh and Reticulum bridge first, with its test.
- Add the fact (D7): three values, as holder's `Resolution` has them (`crates/holder/src/pool.rs:24-31`), reported by `Transport::carrier_context()` and on each session's `IngressContext`. The rule then reads both legs: a leg that hides its peer does not bridge to one that shows an address unless the owner allows it.
- Leave `relay/i2p.rs` as it is. Folding it in changes its two protocol names, and gemot's `i2p_offer.rs` with them; that is a later plan's work.

### Step 8. LXMF

Read: `crates/comms/src/adapter.rs:68-104`, `misfin_adapter.rs` as the pattern, `model.rs` (`ProtocolKind::Lxmf` exists); retinue `crates/outrider/src/lib.rs` and `apps/signalman` for how an app drives it; `crates/outrider/oracle/interop_direct_send.py` and `interop_direct_receive.py` for a stock round trip.

- A feature `lxmf-adapter` in `mere-comms`, opt-in like `misfin-adapter`. outrider is under the Reticulum License (`retinue/crates/outrider/LICENSE`), so the default build must not pull it.
- One conversation per correspondent, keyed by LXMF destination. History belongs to the app, as the model's `Lxmf` kind says: the adapter is handed a store, as `MisfinAdapter` is handed a `MailboxStore`.
- `delivery_status` comes from an LXMF delivery proof. A carrier taking the packet is not delivery (`adapter.rs:88-91`).
- Keep outrider's types out of the adapter's public surface. Which Reticulum stack Signalman runs on is not ruled, and the adapter must not settle it.
- The stock round trip follows outrider's oracle scripts. Retinue's oracle pins move only by its signed-fetch rule; do not move them.

### Step 9. Radio keys

Read: `crates/sync/src/space/host.rs:127-225`, `sync_lane/spaces.rs:40-60`, `crates/transport/src/reticulum_transport.rs:145-150`; the Radio keys phase above; persona document D72 in dramatis.

- Write the design here first, as *Mine, to be judged*: how a dial tells the device which graph it wants before the device proves a key, without that name crossing the link in clear. On a stream carrier the protocol name travels inside the outer handshake; on Reticulum a destination name is hashed with the identity.
- Prove it on Reticulum over TCP, with two graphs on one endpoint bound by `ReticulumTransport::builder_for` to an unassociated key.
- The setting is per graph, and its default follows whether the graph has an interface to itself.

### Step 10. Reading key

Read: `crates/resolve/src/p2panda.rs`, `crates/sync/src/overlay/host.rs`; in graphshell, where a host builds the overlay it reads releases and public spaces through.

- Find and record which key that overlay's endpoint binds today. If it is already apart from every graph's key, the first done-condition is all that changes here.
- The host code that binds the key lives outside Murm. A change there is a commit in that repository.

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

### layer_map D3. No public commons for now

Question: Is there a public commons, and built from what? Put to Mark with a lean: none for now, and if one is wanted later, built from what the stack holds. Mark (2026-12-09), answering questions 3 to 7 together: **"I will take your leans."**

- Kademlia and gossipsub stay out, and there is no Commons phase. Public spaces and releases are found as now: the overlay on iroh, announces on Reticulum.
- When something needs public finding at a size the address book cannot hold, the commons is an iroh endpoint apart from any graph's, under a commons key, running the overlay's discovery and gossip for public topics only.
- Not taken: a libp2p swarm on IP with Kademlia and gossipsub.

Links: area transport · applies carriers_under_iroh D4 · summary No commons now; a later one is the stack's own overlay on a separate iroh endpoint under a commons key

### layer_map D4. A fresh key to read public things, a device key to serve them

Question: Which key reads and serves public things, one per device or one per session? Lean put to Mark: a fresh key per session to read, a stable key per device under a commons label to serve. Mark (2026-12-09): **"I will take your leans."**

- A host reading a public space or release binds a key made for that session, listed in no document.
- A host serving one binds a key per device under a commons label, never a graph's key.
- This holds without a commons: a reader on iroh shows relays and holders the key its endpoint binds.
- Not taken: one key per device for reading too.

Links: area custody · draws on layer_map D3 · governs Reading key · summary Public things are read under a key fresh per session and served under a per-device key under a commons label

### layer_map D5. Private topic discovery stays on iroh for now

Question: Does private topic discovery run on the stream carriers? Lean put to Mark: no, until a space off iroh needs peers its documents do not name. Mark (2026-12-09): **"I will take your leans."**

- Off iroh a space finds peers by invitation routes, device documents and, for public spaces, announces.
- If it is built later, two conditions stand: `share_nodes_with_common_topics` on, and an address book per carrier, so an anonymous link never carries clearnet routes.
- Not taken: p2panda's discovery over `Transport` as one more `PeerSource` now.

Links: area transport · draws on layer_map D1, murm_under_p2mere D42 · summary Topic discovery stays on iroh; off iroh, routes, documents and announces find peers

### layer_map D6. BLE binds a device alias; Reticulum a key per graph where it can

Question: Which key does a radio carrier bind? Lean put to Mark: on BLE a device alias, fresh at each start; on Reticulum a key per graph where each graph has its own interface and a device alias on a shared radio, as a setting per graph. Mark (2026-12-09): **"I will take your leans."**

- A device alias is an unassociated key no document lists. The graph's carrier key proves itself inside the link, and admission stays on that listed key.
- BLE: the alias, made at each start.
- Reticulum: a key per graph, as D72 has it on iroh, where the graph has an interface to itself; the alias, kept across starts, where graphs share one radio. A setting per graph says which.
- The cost taken with the alias: anyone who can dial the device, or holds two of its invitations, can tell the graphs share a device.
- Not taken: a key per graph on every radio; the alias on every Reticulum interface.

Links: area custody · refines dramatis:persona document D72 · governs BLE, Radio keys · summary BLE binds an unassociated device key fresh per start; Reticulum binds a key per graph where it has its own interface and a device alias on a shared radio

### layer_map D7. What the other side learns is a fifth carrier fact

Question: Is what the other side learns about you a fifth carrier fact? Lean put to Mark: yes, reported by `Transport::carrier_context()`. Mark (2026-12-09): **"I will take your leans."**

- A carrier reports it before any session and on each session's context, beside the four facts of murm_under_p2mere D5.
- The relay's rule reads it from each leg. holder keeps its own list, since three of its classes have no `Transport`.
- Not taken: the owner declaring each relay leg.

Links: area transport · refines murm_under_p2mere D5 · governs Relay, BLE · summary Carriers report what the other side learns as a fifth fact; the relay's cross-carrier rule reads it

## Open questions

Questions 1 to 7 are answered as layer_map D1 to D7, in order. One is open, and goes to Mark. It blocks no step.

8. Does Noise over TCP become a carrier on `Transport`? Step 4 found this plan wrong about the route (Findings): a `noise+tcp://` hint is dialled by `SyncLane::dial_noise_tcp` over a socket the caller owns, with one handshake and one sync session per TCP connection. Nothing in Murm, gemot, isocosm, turnstone, graphshell, mere, inker or knot-editor uses `NoiseListener`, which now holds the mux, and none of them serves a `noise+tcp://` socket (grep at each `main` on 2026-12-10). Three answers:
   - Leave it. A hint dial fetches once and closes, so a connection per fetch costs the one handshake it would pay anyway. `NoiseListener` stays as the tested Noise then yamux stack that BLE is built from.
   - A TCP carrier on `Transport`, built from `NoiseListener` and an address book, with murm-holder, murm-resolve and the sync lane dialling through it. A space host could then run over plain TCP and the relay could bridge to it. It changes the bytes on a `noise+tcp://` hint, since yamux follows the handshake, so whoever serves one changes with it.
   - Delete `NoiseListener` and keep the mux for I2P and BLE.

   Recommended: leave it until something wants a second protocol on a TCP hint or a space over plain TCP, then the second. *Mine, to be judged.*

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

Looked into for questions 3 to 7 on 2026-12-09, at the same commits.

- carriers_under_iroh D4 gave as a reason that "with carriers beneath iroh, p2panda's discovery reaches them without a DHT" (`archive_docs/2026-12-09/2026-12-09_carriers_under_iroh_plan.md`, D4). Its not-taken list holds "Kademlia for public logs only".
- On iroh, public things are found through the overlay: a random walk from bootstrap nodes (`crates/overlay/src/discovery/actors/walker.rs:37-39`), gossip starting from address-book peers tagged with the topic (`crates/sync/src/overlay/host.rs:231`), and resolve asking who is tagged (`crates/resolve/src/p2panda.rs:7-12`).
- The overlay's `TransportAddress` has one variant, `Iroh` (`crates/overlay/src/addrs.rs:600-611`), so the discovery protocol's node list can carry iroh addresses only.
- A device document publishes an address per carrier, and the directory hands each to `Transport::learn_address` before a dial (`crates/transport/src/directory.rs:14-19,38-47,121`). iroh, I2P and memory implement it (`iroh_transport.rs:355`, `i2p_transport.rs:299`, `memory.rs:200`); Reticulum takes routes.
- Three places already separate a link's address from the key proven inside: an anonymous I2P destination comes from an `UnassociatedKeypair` and shares no bytes with any identity (`crates/transport/src/i2p/anonymous.rs:7-13,40`); `SpacePeer` holds the carrier's peer and the key to prove apart (`crates/sync/src/space/peers.rs:29-38`); Notochord's `SecureIdentityPolicy::BoundChannelApplicationProof` accepts a subject's signature over the channel binding without the channel key deriving from the subject (`dramatis/crates/notochord/src/facts.rs:264-280`).
- `ReticulumTransport::builder_for` takes any custodied key, an unassociated one included (`crates/transport/src/reticulum_transport.rs:145-150`).
- The door admits only when the transport proved a carrier key that exactly one verified document lists (`crates/transport/src/directory.rs:14-19`). The key it judges is the one the session proved (`crates/sync/src/space/gate.rs:60-64`, `space/lane.rs:418`), which under `SpaceHost::noise` is the key proven inside the link. So a carrier bound to an unlisted key is admitted today when the listed key runs the inner handshake. A host proves one key and accepts once per carrier (`crates/sync/src/space/host.rs:137,220`), so two graphs cannot share a carrier yet.
- Personal graphs bind iroh only (`graphshell/host/ports/mere-resident/src/sync/personal_sync_host.rs:415-416`). mere-cli binds iroh, I2P and Reticulum from one derived key (`graphshell/host/ports/mere-cli/src/carriers.rs:72-102`).
- `Transport::carrier_context()` reports a carrier's facts before any session exists (`crates/transport/src/transport.rs:63-74`). holder's `CarrierClass` also names `NoiseTcp`, `Onion` and `InProcess`, which have no `Transport`.

Learned building step 1 on 2026-12-10, at murm `a5618e8` and gemot `0bb0923`.

- The six relay files moved unchanged but for six `# Errors` doc sections; `Credentials` was murm's only use of `insigne`, so murm's optional `insigne` went with it. Whatever its features, `murm-relay` needs `transport`'s `iroh`, `noise` (the shared gate, `transport::security`, sits under `noise`) and `notochord`.
- The relay uses `tokio::select!` and `try_join!`, but murm never named tokio's `macros`; it built through feature unification. `murm-relay` names it.
- `murm-relay` is in the default workspace build, where `murm`'s relay sat behind a feature. So its six public functions without an `# Errors` doc met `missing_errors_doc` for the first time (now written), and it turns on `transport`'s `noise` and `notochord` for `cargo clippy --workspace` and `cargo test --workspace`. That compiles `transport`'s Notochord tests there, and `secure_admission_binding_preserves_carrier_and_binds_real_noise_facts` (`crates/transport/src/noise/tests.rs:100`, 103 lines) now shows a `too_many_lines` warning. Left for step 3, which rewrites that test.
- gemot's `crates/gemot` no longer takes `murm`; only `crates/commons` does, as a dev-dependency for the cabal fixtures step 2 replaces.
- Murm has no test that runs `RelayService` or `RelayChannel` over a carrier: its six relay tests drive the budget and the pump on in-memory pipes. The only such test is gemot's `native_two_workers_encrypted_forwarding_failover_and_live_withdrawal`, and every test that binds an iroh endpoint fails where there is no IPv6, before any relay code runs (receipts). The I2P relay is driven over a scripted SAM bridge by gemot's `scripted_sam_two_workers_keep_privacy_profile_and_fail_closed` and `worker_shutdown_drains_a_stalled_secure_setup`.
- That SAM scenario takes about 14 s of its 15 s timeout on a 4-core host, and under the parallel test runner it and `worker_shutdown_drains_a_stalled_secure_setup` fail on gemot `c278d10` as well. Run gemot's relay tests with `--test-threads=1`.
- gemot's `main` does not resolve until `murm-relay` is on Murm's `main`. Push Murm first.

Learned building step 2 on 2026-12-10, at murm `2f2d2cc`, gemot `5410f54`, isocosm `f6bf5d1`, turnstone `0730a2b`, graphshell `141ceff` and retinue `b1c47b3`.

- gemot took the crate for one test. `identical_signed_ciphertext_survives_native_drop_and_reticulum_tcp` used `CabalKeyring` only as the `DropProtector` of a protected drop (`crates/commons/src/chat/tests/exchange.rs:162`); no gemot test depended on cabal behaviour.
- isocosm's `verify_current` took `&CabalMembership` as well as `capture` did (`crates/isonetry/src/campaign_secrets.rs`), so both now take the channel, members and revision; the step named only `capture`. Nothing outside that module's tests calls either, so no caller builds the membership from a running cabal. What supplies the audience is recorded as a question in `isocosm/design_docs/2026-10-28_session_network_plan.md`.
- isocosm's root manifest also named `murm` under `[patch."https://github.com/merely-made/retinue.git"]`. Cargo refuses a patch whose source holds no package of that name ("patch location ... does not contain packages matching"), so the entry went in isocosm's commit; left, it would stop isocosm resolving once Murm's `main` loses the package. gemot's unused workspace entry for `murm` went too.
- isocosm's `cargo check --workspace --all-features --all-targets` stops in `crates/isonetry/src/family_network/invited.rs` before and after the step: graphshell-host's `InvitationTerms` has no `salt` and `Invitation::hello` takes an `InvitationParty` (graphshell `8e7640e`). `isocosm-genet` needs `family-net`, so isocosm's default workspace build is red on graphshell's `main` whatever Murm holds. Every other workspace member checks with every other feature and all targets, against Murm's `main` and against the new tree.
- After `SessionLane`, `murm-relay`'s `Admission` and `Credentials` are used by its own relay code and by gemot's relay pools only; nothing in turnstone, graphshell or retinue names them. Inside Murm, the workspace entries `murm-relay` and `proofs` had no user but `crates/murm`.
- Outside the plan's list, `mere/cable/v1` or the crate was also named in `crates/transport`'s `memory.rs`, `transport.rs`, `blobs.rs`, the second ALPN comment in `reticulum_transport.rs`, `reticulum_transport/tests.rs` and its README, and in murm-sync's `joined_space.rs` (`JoinedSpace<CabalExt>`) and `sync_lane.rs` ("Murm's session lane"). All now name what remains. The root README's and `CLAUDE.md`'s "conversations" still hold through `mere-comms`, and `source-import.json` records an import; they stay.
- turnstone, graphshell and retinue use no `ProtocolKind::Murm`, `cabal_ticket` or `set_identity` on their `main`. The `/tmp/rev` reference clones were behind `main` (turnstone `9da9d54`, graphshell `845fa3d`), so the checks ran on fresh clones.

Learned building step 3 on 2026-12-10, at murm `f0f89de`, against libp2p's Noise spec (`libp2p/specs` `noise/README.md`, r5) and peer-id spec (`peer-ids/peer-ids.md`), with libp2p-noise 0.47.0 from crates.io and dramatis `cc18493`.

- libp2p-noise's latest release is 0.47.0 (2026-09-11), on libp2p-core 0.44, libp2p-identity 0.3, prost 0.14 and snow 0.10 with its ring resolver. The 0.48 and libp2p-core 0.45 in the archived plan's Findings are rust-libp2p's master, unreleased.
- libp2p-noise runs over any `futures` `AsyncRead + AsyncWrite` through libp2p-core's `InboundConnectionUpgrade` and `OutboundConnectionUpgrade` (`libp2p-noise` `src/lib.rs`), with no swarm and no multistream-select; a tokio pipe through tokio-util's `compat` is enough. Its `Output` exposes no handshake hash, as the archived Findings said.
- The spec names no prologue. libp2p-noise's is empty unless set, as is snow's, so Murm sets none.
- libp2p-noise's responder refuses a first message with any payload (`recv_empty`, `src/io/handshake.rs`). Its payload schema is proto3, `identity_key` and `identity_sig` as plain bytes, and it sends `extensions` only for WebTransport certificate hashes.
- libp2p-noise puts at most 64,511 plaintext bytes in a transport message (65,535 less 1,024 spare, `src/io/framed.rs`), Murm 65,519. Each reads the other's; the interop test sends 150,000 bytes each way.
- The largest handshake message is now message two, 200 bytes (32 ephemeral, 48 encrypted static, a 104-byte payload and its 16-byte tag), and message three is 168; before, message two was 96 and the largest setup frame the 112-byte identity proof. `SetupLimits` still accepts a `max_frame_bytes` from 128 (`security.rs:143`), so a budget from 128 to 199 now refuses every Noise setup at the security stage. Its default is 4096 and gemot's relay pool sets 8192; nothing in Murm or gemot sets less. The floor was left, since `valid()` does not promise a budget that completes (`max_read_bytes` of 2 passes it too).
- Who learns whose key, and when (checked at `f0f89de` by the reviewer of step 3): the dialler now verifies the listener's payload in message two before it sends its own key in message three (`noise.rs`, `handshake_limited`). Before, the dialler wrote its identity proof first, so any listener that finished the handshake learned it. The check that the proven listener is the one that was dialled still runs after the handshake (`security.rs`, `expected_peer`), as it did, and as libp2p-noise's callers do: a listener holding any Ed25519 key still learns the dialler's key before the dialler hangs up on a wrong one.
- `mere-transport` with `noise` and without `iroh` did not compile before this step: `NoiseListener` takes tokio's `net`, which only iroh turned on. The conformance workspace builds it that way, so `noise` now names `tokio/net`, and `noise/tests.rs`'s iroh test sits behind `iroh`. `noise` no longer needs `hkdf`; it keeps `sha2` for the native iroh binding (`iroh_carrier/native_security.rs`).
- dramatis' Notochord names `mere/noise/XX_25519_ChaChaPoly_BLAKE2b` only as a fixture profile in its own test, with a 64-byte hash (`crates/notochord/tests/secure_channel.rs:64`). `SecureChannelFacts::is_valid` takes a 32- or 64-byte binding (`crates/notochord/src/facts.rs:232`). Nothing in dramatis names Murm's profile, version or suite, so dramatis needs no change.
- Outside Murm, gemot's relay tests (`noise_initiator`, `noise_responder`) and knot-editor (`publish_carrier.rs`, `publish_client.rs`, `publish_host/tests`) call the Noise API. Neither names `handshake_hash`, `NOISE_PROFILE` or `NOISE_PARAMS`, so neither needs a source change, and both speak the new wire once they take Murm's `main`. gemot's relay tests were run (receipts); knot-editor was read at the `/tmp/rev` reference clone `8801e8d`, not refreshed and not built.
- The workspace build's 12 `missing_errors_doc` warnings in `noise.rs` now have `# Errors` sections, and the admission test's `too_many_lines` warning went when its signed-field checks moved to a helper (step 1 Findings).
- Murm's own `deny.toml` passes on the conformance workspace with libp2p in it, run from the repository root (`cargo deny --all-features --manifest-path testing/transport-conformance/Cargo.toml check licenses bans`). On the main workspace `licenses` fails before and after this step on `mock_instant` 0.6.1 (`0BSD`), a dev-dependency of `murm-overlay`.

Learned building step 4 on 2026-12-10, at murm `9f2fc46`, with yamux 0.14.1 from crates.io and gemot `5410f54`.

- yamux's latest release is 0.14.1 (Apache-2.0 OR MIT), on futures, log, nohash-hasher, parking_lot, pin-project, static_assertions and web-time; it passes `house convergence` and `deny.toml`'s licences and bans. It has no setting for a stream's window: every stream starts at the spec's 256 KiB and auto-tunes within `max_connection_receive_window` less 256 KiB for every stream the limit allows (`yamux` `src/connection/stream/flow_control.rs`), so that total is the only window knob.
- The `noise+tcp://` route that murm-sync, murm-holder and murm-resolve take is not `NoiseListener`: it is `SyncLane::dial_noise_tcp` and `serve_noise` over a TCP stream the caller owns (`crates/sync/src/sync_lane.rs:204,340`; `crates/holder/src/dial.rs:252`; `crates/resolve/src/carrier.rs:256`). The plan's Findings at `e531f0d` named `NoiseListener` as the route. The mux landed in `NoiseListener`, as the second done-condition says, and those lanes still run one Noise handshake per TCP connection, with the service's protocol as the declaration. `NoiseListener` itself has no caller in Murm or in the neighbours read, outside its tests.
- yamux 0.14 ends the whole connection when an open fails, whatever the reason (`Connection::poll_new_outbound`, `src/connection.rs:111`), and one reason is reaching `max_num_streams` (`:495`). Its peer ends the connection too when an inbound stream passes the limit (`:628`). Murm refuses an open itself at three quarters of the limit (`crates/transport/src/mux.rs:83`), and `a_full_connection_refuses_the_next_open_and_stays_up` pins that the refusal leaves the connection up.
- A stream yamux opens is not watched for writes until its connection is polled again: the stream's queue joins a `SelectAll` without waking the connection's task (`src/connection.rs:839`). A driver that opened a stream and returned `Pending` sent nothing for it until other traffic woke it. The driver now polls again after any open (`crates/transport/src/mux/connection.rs:167`); `each_stream_goes_to_its_protocols_queue_and_an_unserved_one_is_reset` found it.
- yamux writes a frame's 12-byte header and its body in separate writes (`src/frame/io.rs:94-121`), and `NoiseStream` seals each write as a Noise message of its own, so every yamux frame cost two. A `BufWriter` of one Noise message's plaintext under yamux joins them (`crates/transport/src/mux/connection.rs:48`).
- A reset yamux stream reads as a clean end, `Ok(0)` (`src/connection/stream.rs:355`), as a dropped `NoiseStream` read before. A protocol above tells a cut from an end by its own framing, as `StreamSync` does.
- `NoiseHandshakeFacts` compares its local role, so the two ends of one connection never compare equal (`crates/transport/src/noise/facts.rs:24`); the handshake hash is what both ends share.
- The setup gate already fits a connection: the dialler's declaration of `/yamux/1.0.0` is the policy's protocol, the listener's check is the gate's own (`crates/transport/src/security.rs:472-487`), and the lease ends at `admitted`. yamux frames the dialler sends at once are not read during setup, since `NoiseStream` decrypts a frame only when its plaintext is spent.
- Before this step `I2pTransport` spawned a handshake for every SAM stream accepted, with no ceiling but each one's timeout (`crates/transport/src/i2p_transport.rs:232-262` at `db80e32`). The accept gate now holds 16.
- gemot takes no `mux`: yamux is not in its graph, and its relay's I2P path runs on raw `I2pSession`s (`crates/relay/src/i2p.rs`). Its relay tests and example build and pass as before. graphshell's `mere-cli` builds `I2pTransport::new` with an unchanged signature and uses it only through `Transport`; it was read at the `/tmp/rev` clone, not built.

Found on 2026-12-10, after step 4, on the host the steps are built on (a container whose kernel has no IPv6):

- *Mine, to be judged*, and not a step of this plan: `IrohTransport` asked iroh for its IPv6 socket as required, so every bind failed with `Failed to bind sockets` on a host with no IPv6, here and on any machine started with IPv6 off. iroh's own default IPv6 bind is allowed to fail; Murm's `bind_addr` replaced it with a required one (`crates/transport/src/iroh_transport/builder.rs`). Now the IPv6 bind is required only where the host can open a UDP socket at that address on a system-chosen port (`BindIps::v6_available`), and the endpoint binds IPv4 alone elsewhere. Where IPv6 is present nothing changes: a fixed port in use on either family still fails the bind. It is not a setting, since a host with no IPv6 has one way to run; the other choice is a setting that refuses to start without IPv6. The overlay's test carrier and both seed-residue tests bind the same way.
- With it the tests that bind an iroh endpoint run here. mere-transport's lib goes from 108 passed and 24 failed to 132 passed; murm-sync's from 24 passed and 18 failed to 41 passed and 1 failed, with every test file passing; murm-resolve from 8 and 1 to 9; gemot's relay tests from 25 passed and 3 failed to 28 passed (receipts). That shows step 1's second done-condition in full, and runs steps 3 and 4 over iroh for the first time.
- The one left is murm-sync's `both_sides_dialling_at_once_stays_connected_while_the_link_delivers`. What it asserts held in all 48 pairs: a delivering link read connected under the live rule. Its control never came: iroh's path did not once read a delivering link dead, so the test calls the run proof of nothing. Not chased; the control may need both address families.
- mere-transport's `tests/seed_residue.rs` fails in some runs here. A freed block of 3,216 bytes holds the seed in none to five of the five transport runs of a process, and the test fails when it is all five: 3 of 12 processes on a build with the IPv6 bind call taken out, 1 of 8 with the change as landed. So the block is not the change's. Whether it is this host's scheduling or a residue ruling 51's receipts did not see is not known; it wants a run on the host those receipts came from.

Learned building step 5 on 2026-12-10, at murm `c04e676`, with yamux 0.14.1 from crates.io and gemot `5410f54`.

- `SetupGuard::native` sat behind feature `iroh`. It now sits wherever `transport::security` does (feature `noise`), generic over `NativeSecured` (`crates/transport/src/security.rs:558`); with `noise` alone nothing implements the trait. `IrohStream::native_channel_facts` stays an inherent method beside the trait's (`crates/transport/src/iroh_carrier/native_security.rs:20,68`), so code that calls it on an `IrohStream` is unchanged. `NATIVE_PROFILE` and `NativeChannelFacts` moved to `security/native.rs` and keep their paths under `transport::security`.
- The compile-fail doc tests fail for the reasons they name, read from `cargo test --doc -- --nocapture`: E0451 for `NativeChannelFacts`' private fields (`crates/transport/src/security/native.rs:29`), E0277 for `Plain: Sealed` (`:47`), and E0277 for `DuplexStream: NativeSecured` on `SpaceHost::native` (`crates/sync/src/space/host.rs:188`). Stable rustdoc does not check an error code named in a `compile_fail` fence (a wrong one, `E0599`, still passed), so none is written there, and a doc test that began to fail for another reason would still pass.
- `space_converge`'s compile-time check (`crates/sync/tests/space_converge.rs:241-263`) is the ambiguity probe `static_assertions` uses for `assert_not_impl_any!`. Naming `I2pTransport` or `IrohTransport` in it fails to build (E0283), so the check can fail.
- The replay was real. yamux 0.14.1 takes a SYN for any id of the peer's parity that is not in its stream map (`src/connection.rs:619-626`, and `:722-729` for a window update), and an id leaves the map once both ends have dropped its stream (`on_drop_stream`, `:516`). With the new check taken out, the wire test's reused id is not reset within 5 s (`crates/transport/src/mux/ids/tests.rs:182`).
- Ids do reach the wire out of order. `poll_new_outbound` assigns the id (`src/connection.rs:855`), the SYN rides the stream's first frame (`src/connection/stream.rs:211-216`), and the connection takes its streams' frames through a `SelectAll` (`src/connection.rs:430`). A stream closed before its first write sends a FIN without a SYN (`stream.rs:421-436`, `src/frame.rs:101`), and one dropped sends an RST (`connection.rs:527`); neither opens it at the peer, so its id is never seen. Murm writes a stream's protocol frame as soon as it opens (`crates/transport/src/mux/pool.rs:353-355`). The id is readable where the driver takes an inbound stream, before any of its bytes are read, and a refused stream is dropped there, so it never counts against the connection or reaches a protocol's queue (`crates/transport/src/mux/connection.rs:203`).
- The I2P line's counters are the carrier's: Bo's accept gate established and admitted two connections, and each dialler's dial gate one (`space_converge.rs:230-235`). They do not tell the two hosts apart: under `SpaceHost::noise` the inner handshake would run on the space lane's own gate, which the host does not expose. That no handshake runs inside a session rests on `SpaceHost::native` calling `SetupGuard::native`, which reads no byte.
- mere-transport's `tests/seed_residue.rs` failed in this step's full run, on the 3,216-byte block of the Findings above. Its binary from each build was run alternately as a process: 13 of 35 failed at `c11644a` and 18 of 35 at `c04e676`; through `cargo test`, 2 of 8 and 4 of 8. Neither the iroh carrier's bind nor the test changed in this step. These counts do not establish a difference; not chased.
- Outside Murm, at the `/tmp/rev` reference clones (gemot `5410f54`, turnstone `4c26b75`, graphshell `141ceff`, knot-editor `d0e6069`, isocosm `f6bf5d1`, mere `651a513`), nothing names `SpaceHost::native`, `SpaceHost::noise`, `SetupGuard::native`, `NativeChannelFacts`, `NATIVE_PROFILE` or `native_channel_facts`. gemot and turnstone build a `SyncLane` with `SyncLane::new`, which did not change; gemot, graphshell and knot-editor take a `SpaceHost` built elsewhere, such as the overlay's (`crates/sync/src/overlay/host.rs:267`), whose streams are `IrohStream`s and keep their wait for the dialler to close. gemot's relay tests and example were run against the step (receipts); the others were not built.

Learned building step 6 on 2026-12-10, at murm `5081248`, with gemot `5410f54`.

- One key gives one id on iroh and Reticulum: iroh's `PeerID` is the public half of the seed it binds (`crates/transport/src/iroh_transport/builder.rs:337`), Reticulum's the public half of its master key (`crates/transport/src/reticulum_transport.rs:170`). `space_converge`'s mixed line asserts it for Bo, whose two carriers come from one key (`crates/sync/tests/space_converge.rs:156`).
- A dial on a carrier with no route costs whichever ends first, the setup deadline or the carrier's connect timeout, since a lane runs `connect_session` under the setup guard (`crates/sync/src/sync_lane.rs:260,316`). Reticulum waits for an announce up to its connect timeout (`crates/transport/src/reticulum_transport/routes.rs:113`), and the default setup deadline is 10 s (`crates/transport/src/security.rs:82`), raised to 300 s for a narrowband carrier. With `holds_route` ignored, Bo's dial to Ada in `a_host_dials_each_peer_on_a_carrier_that_holds_a_route_to_it` waited 60.1 s on its narrowband Reticulum leg before iroh answered; with it, the dial goes to iroh at once (receipts).
- No carrier reports `metered`, and neither iroh nor Reticulum over TCP reports a rate (`crates/transport/src/accepted.rs:133`, `crates/transport/src/reticulum_transport.rs:301`); I2P reports `Constrained` (`crates/transport/src/i2p_transport.rs:234`). So on today's carriers the two preferences order iroh, Reticulum over TCP and I2P alike: the IP carriers tie and keep the owner's order, and I2P comes after both. A member on iroh and I2P therefore dials iroh first under either order. What the other side learns (D7) is not on `IngressContext` yet, and the preference does not read it; until step 7 adds it, an owner who wants I2P first lists only I2P, or wraps a carrier to report other facts.
- `PeerID` is 192 bytes, not 32: clippy's `large_enum_variant` measured a variant of two at 384. `SpaceHostError::KeysDiffer` carries the two keys as 32-byte arrays (`crates/sync/src/space/host.rs:74`).
- When both ends dial on different carriers, the iroh session forms before the Reticulum one, and the smaller id's Reticulum dial still survives at both ends (`peers_that_dial_each_other_on_two_carriers_keep_one_session`, `crates/sync/tests/space_legs.rs:378`). The lane's claim rule needed no change (`crates/sync/src/space/lane/slots.rs:33`).
- The tests beyond the mixed line went to a file of their own, `crates/sync/tests/space_legs.rs`, under feature `reticulum`: `space_converge.rs` holds 421 lines with the line, and the rest would pass the ceiling. Its helpers `accept` and `wait_for` moved to `tests/support/mod.rs` for both files.
- `lane.rs` split along its own sections: one session per peer in `lane/slots.rs` (152 lines), dialing and the door in `lane/dial.rs` (127), the roof keeping the types, the drain, relay, rejudge and leave (372 with this step).
- Outside Murm, at the `/tmp/rev` reference clones (gemot `5410f54`, turnstone `4c26b75`, graphshell `141ceff`, knot-editor `d0e6069`, isocosm `f6bf5d1`, mere `651a513`): nothing builds a `SpacePeer` by literal, matches `PeerEvent`, implements `PeerSource`, or names `SpaceHost::native`, `SpaceHost::noise` or `Dialer`. gemot, graphshell and knot-editor take a `SpaceHost` built elsewhere and pass it to `JoinedSpace`; gemot and turnstone call `SyncLane::new`. None of those signatures changed. Outside Murm only knot-editor's publish-host tests implement `transport::Transport` (`LinkCarrier`, `crates/knot-editor/src/publish_host/tests.rs:135`), and the new `holds_route` has a default, so it asks nothing of them. gemot's whole workspace checks against the step, and its relay tests pass (receipts); the others were read, not built.

Learned building step 7 on 2026-12-10, at murm `7e277ee`, with gemot `5410f54` and Notochord at dramatis `e19d447`.

- Murm now runs `RelayService` over carriers of its own: `crates/relay/tests/bridge.rs` over iroh and Reticulum, `tests/rule.rs` over in-process pairs with Noise legs. Step 1 found none; gemot's native test was the only one.
- gemot passes `RelayChannel::open` an `&Arc<IrohTransport>` (`crates/gemot/src/moot/relay/tests/native/processes.rs:263-265`), which reached `&IrohTransport` by deref. Deref coercion does not reach a generic parameter: with `carrier: &C` the call names `C = Arc<IrohTransport>`, which is no `Transport`, and gemot failed to build. `RelayChannel`'s `connect`, `accept` and `open` therefore keep iroh's types (`crates/relay/src/session.rs:127,177,212`), and `connect_on`, `accept_on` and `open_on` take a leg (`:146,194,228`). `RelayService::new` could widen (`:268`): gemot passes it an `Arc<IrohTransport>` by value.
- A relay dials its target inside the entry session's setup (`guard.run` in `serve`, `crates/relay/src/session.rs:337`), and the client's own setup waits for the relay's ready frame. So one `SetupLimits` deadline, per service and per client, covers a dial on the target leg. The default is 10 s; the bridge test sets 30 s for its Reticulum leg, and a relay with a slow target leg needs the same.
- I2P's sessions name `TransportKind::Noise` (`crates/transport/src/i2p_transport.rs:235`), so the transport kind cannot tell I2P from Noise over TCP. The new fact does: I2P reports `Hidden`, Noise over TCP `NetworkAddress` (`crates/transport/src/accepted.rs:169`).
- A recipient on a carrier that proves no peer must not set `require_transport_identity`: Notochord refuses a session with no carrier-authenticated initiator under it (`notochord` `src/policy.rs:244`), and Reticulum's accepted sessions carry none. On a Noise leg the secure initiator must still be the hello's subject or its derived signer (`notochord` `src/secure.rs:146-150`), so a relay's Noise key on a leg is its identity key, as the bridge test gives it.
- `RelayService::new` now takes any carrier whose streams prove their peer, `I2pTransport` among them. So there are two ways to relay on I2P: `I2pRelayService` on raw SAM sessions under its own protocol names, and `RelayService` over `I2pTransport`'s mux under `murm/relay/stream/v1`. No test runs a flow over an I2P leg; `tests/i2p_rule.rs` builds the relay only.
- Reticulum's report differs from holder's class: the carrier says `NetworkAddress` with a TCP interface (`crates/transport/src/reticulum_transport.rs:177,316`), holder's `CarrierClass::Reticulum` says `MeshPseudonym` (`crates/holder/src/pool.rs:59`). Under the carrier's report a relay with an I2P leg and a Reticulum-over-TCP leg is refused by default; under holder's it would build.
- The rule's per-flow reads can fail their tests: with the check before the dial taken out, `a_flow_reads_the_entry_sessions_report_before_it_dials_the_target` fails, and with the check after it, `a_flow_reads_the_target_sessions_report_after_it_dials` fails (receipts).
- `CarrierPreference` reads `metered` and `rate` (`crates/sync/src/space/preference.rs:43,52`). The new fact sits on the same `IngressContext`, so an order that puts a carrier that hides this host first now has something to read; the preference was not extended.
- Outside Murm, at the `/tmp/rev` reference clones (gemot `5410f54`, turnstone `4c26b75`, graphshell `141ceff`, knot-editor `d0e6069`, isocosm `f6bf5d1`, mere `651a513`, inker, retinue, dramatis, p2mere): only gemot names `RelayService`, `RelayChannel` or `RelayTarget`. Only knot-editor builds an `IngressContext` by literal, with `..IngressContext::bare(..)` (`crates/knot-editor/src/publish_host/tests.rs:156-159`), so the new field compiles there; graphshell takes the constructors (`webrtc_door.rs:520`, `door/browser_carrier.rs:457`), and its in-process sessions now report `Hidden`. Nothing names `murm_holder::Resolution`. knot-editor's `LinkCarrier` implements `Transport` with the default `carrier_context()`, which reports no value; it is no relay leg. gemot's workspace checks and its relay tests pass against the step unchanged (receipts); the others were read, not built.

## Progress

2026-12-09: plan filed; carriers_under_iroh archived, D3 carried, D1, D2 and D4 reopened.
2026-12-09: layer_map D1 ruled: BLE and I2P stay stream carriers on Transport.
2026-12-09: corrected against source at `e531f0d`. Jobs 1 and 5 restated; phases Once, Legs and Relay crate added; Cable moved behind Relay crate; layer_map D2 recorded; questions 5 to 7 added.
2026-12-09: Work order added: rules, an order for eight phases, and steps for each.
2026-12-09: questions 3 to 7 looked into and restated with their options; recommendations on 3 and 5 changed to not now.
2026-12-09: layer_map D3 to D7 ruled. Phases Radio keys and Reading key added, with steps 9 and 10; Commons is not built.
2026-12-10: Relay crate (step 1) landed: `crates/relay`, package `murm-relay`, holds the relay, `Admission` and `Credentials`, feature `i2p`; `crates/murm` lost `relay` and `relay-i2p` (murm `a5618e8`), and gemot's relay pools take `murm-relay` (gemot `0bb0923`). gemot's relay host, three relay test modules and `relay-pool` example build; 25 relay tests and the example's 5 pass, and the three that bind an iroh endpoint fail here exactly as on the untouched baseline (no IPv6). They want a run on a host with IPv6 before this done-condition is shown in full.
2026-12-10: Cable (step 2) landed: `crates/murm`, `mere-comms`' `murm-adapter`, `ProtocolKind::Murm` and the pane's `cabal_ticket` are gone (murm `2f2d2cc`), after gemot's commons tests took a drop protector of their own (gemot `5410f54`) and isocosm's campaign secret audiences took their values directly (isocosm `f6bf5d1`). gemot, turnstone's `ports/graphshell`, graphshell's `mere-moot` and retinue's signalman build against the new tree; isocosm does but for `family-net`, which fails the same before the step (Findings). 87 tests went with the code: 81 in `crates/murm`, 6 in `murm_adapter.rs`.
2026-12-10: Noise (step 3) landed: `transport::noise` speaks libp2p's Noise spec, `Noise_XX_25519_ChaChaPoly_SHA256` with the `NoiseHandshakePayload` in messages two and three and a fresh static key per session, profile `mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519` version 2 with a 32-byte handshake hash, and the BLAKE2b profile is gone (murm `f0f89de`). transport-conformance holds libp2p-noise 0.47.0 and completes the handshake with it as initiator and as responder, with 150,000 bytes each way. The two Notochord tests and the 14 setup-gate tests pass; the transport, murm-sync, murm-relay, murm-holder and murm-resolve tests and gemot's relay tests fail exactly the tests they failed before the step, each at an iroh bind. No other repository changed.
2026-12-10: Mux (step 4) landed: `transport::mux`, feature `mux`, holds one connection per peer on the stream carriers, a carrier stream, one Noise handshake through the shared gate declaring `/yamux/1.0.0`, then yamux 0.14.1, with each stream naming its protocol in its first frame (murm `9f2fc46`). `I2pTransport` and `NoiseListener` run on it; `NoiseListener`'s parked list, `connect_to` and `accept_from` are gone. Several ALPNs share one SAM stream and one handshake (`several_alpns_share_one_sam_stream_and_one_handshake`) and one TCP connection and one handshake (`several_alpns_share_one_tcp_connection_and_one_handshake`); setup budgets count connections (`setup_budgets_count_connections_not_streams`); accepted and outbound facts per stream are as before (both tests). The transport, murm-sync, murm-relay, murm-holder and murm-resolve tests and gemot's relay tests fail exactly the tests they failed before the step, each at an iroh bind. No other repository changed.
2026-12-10: question 8 filed (Noise over TCP as a carrier). The iroh carrier binds IPv4 alone on a host with no IPv6, *Mine, to be judged*; the iroh tests of steps 1 to 4 run on the build host with it, and gemot's relay tests pass whole.
2026-12-10: Once (step 5) landed: the gate's native mode takes any stream that implements the sealed `transport::security::NativeSecured`, which `IrohStream` and `MuxStream` do; a mux stream's evidence is its connection's Noise handshake bound to the stream, with its opener as initiator; each end of a mux connection refuses a stream under an id its peer has used (murm `c04e676`). `space_converge`'s I2P line runs `SpaceHost::native` with one connection setup on each side of each link (`a_line_converges_over_i2p`). Reticulum and the memory carrier do not compile there (`a_carrier_that_proves_no_peer_cannot_take_the_native_path`, and a compile-fail doc test on `SpaceHost::native`), and Reticulum's line still runs `SpaceHost::noise`. A stream's security facts carry its connection's handshake hash bound to the stream, and a Notochord hello verifies on its own stream and on no other of the connection (`a_streams_native_facts_bind_its_connections_handshake_hash_and_the_stream`). The transport, murm-sync, murm-overlay, murm-relay, murm-holder and murm-resolve tests and gemot's relay tests fail exactly the tests they failed before the step, but for mere-transport's `seed_residue`, which fails before and after it in some runs (Findings). No other repository changed.
2026-12-10: Legs (step 6) landed: `SpaceHost::builder()` takes several carriers, each `native` or `noise`, and refuses two keys (`a_host_given_two_keys_refuses_to_build`); `SpaceHost::native` and `SpaceHost::noise` are hosts of one carrier, unchanged for callers. A dial tries first the carriers that hold a route to the peer (`Transport::holds_route`, new) in the order `CarrierPreference` gives from each carrier's reported facts, unmetered first by default (`a_host_dials_each_peer_on_a_carrier_that_holds_a_route_to_it`, `a_doubly_reachable_peer_holds_one_session_on_the_carrier_the_preference_picks`). When both ends dial, the smaller id's session survives on the carrier its end picked (`peers_that_dial_each_other_on_two_carriers_keep_one_session`). Ada on iroh, Bo on both and Cyd on Reticulum converge on prior history and on an operation relayed through Bo (`a_line_converges_over_iroh_then_both_then_reticulum`). `lane.rs` split first, with no behaviour change (murm `ef638fe`); the design (`5c62265`) and the change (`5081248`). The transport, murm-sync, murm-overlay, murm-relay, murm-holder and murm-resolve tests and gemot's relay tests fail exactly the tests they failed before the step. No other repository changed.
2026-12-10: Relay (step 7) landed: `RelayService<E, T>` takes an entry leg and a target leg, each a `RelayLeg` native on a carrier whose streams prove their peer or Noise inside any other, and `RelayService::new` keeps one carrier for both, so gemot builds unchanged; a live stream runs from Ada on iroh through Bo on iroh and Reticulum to Cyd on Reticulum over TCP, Noise end to end (`a_live_stream_bridges_an_iroh_host_and_a_reticulum_host_through_one_holding_both`) (murm `bf651a7`). `transport::Resolution`, holder's three values, is reported by `carrier_context()` and on every session's `IngressContext`; the relay refuses a leg that hides this host beside one that shows its address, an unknown counting as either, at build and per flow, unless `RelayLegs::allow_hidden_to_address` (`tests/rule.rs`), and a relay with one leg on I2P refuses an iroh leg unless allowed (`a_relay_with_a_leg_on_i2p_refuses_a_clearnet_leg_unless_its_owner_allows_it`) (murm `7e277ee`). The design is `264dbb2`. The transport, murm-sync, murm-overlay, murm-relay, murm-holder and murm-resolve tests and gemot's relay tests fail exactly the tests they failed before the step, but for mere-transport's `seed_residue`, which fails before and after it in some runs (receipts). No other repository changed.

## Risks

| Risk | Where it bites | Guard |
| --- | --- | --- |
| The handshake drifts from libp2p's spec | Noise | the libp2p-noise interop test |
| A mux lets one peer hold many streams cheaply | Mux | setup budgets per connection; per-stream accept bounds unchanged |
| A cross-carrier relay leaks an anonymous leg's peer to a clearnet leg | Relay | the relay's rule over D7's fact, off unless its owner allows it, with tests (`tests/rule.rs`, `tests/i2p_rule.rs`) |
| A key for public things gets reused as a graph key | Reading key | a separate label, pinned by a test |
| A device alias lets one graph's peers learn of another graph | Radio keys | the test that a dialing peer is shown nothing naming the other graph |
| Deleting the conversation crate breaks gemot and isocosm, which follow Murm's `main` | Cable | gemot and isocosm move first; the deleting commit names the commits that moved them |
| A host on several carriers keeps two sessions with one peer | Legs | one proved key per member per graph (D72), and a test with one peer on two carriers |
| A host on an anonymous carrier and a clearnet one dials the clearnet one first | Legs | the preference reads rate and metered only; D7's fact is on each session's context since step 7, and the preference does not read it, so the owner's choice of carriers stays the guard |
| Dropping the inner handshake admits on a weaker proof | Once | only a carrier that reports a proved peer takes the path; a test that a peerless carrier cannot |

# Murm under p2mere: audit and implementation plan

**Status (2026-12-02):** in progress. A2 landed on main (`8e3b3db`); A1 and A3 are next and land together. Since D14 the moved modules land in their own crate, `murm-overlay`.

2026-12-01 · Mark

## Verdict

Do the inversion. The seam is narrow on both sides, so it is smaller than it sounds, and it can land without any wire change.

- **p2mere-net side.** Gossip, sync, discovery and mDNS reach the endpoint through one handle with six methods. Dial, accept and raw-endpoint access happen at six call sites. Everything that binds or dispatches sits in `iroh_endpoint/` (13 files).
- **Murm side.** `p2panda_net::` is named in 8 source files across 2 of Murm's 10 crates: 3 in `transport`, 5 in `sync`.
- **One correction to the arrow.** `p2mere → Murm → iroh` is right as a runtime stack. As a crate graph it contradicts repository_layers D1, which says Replication has no carrier and Peer depends on Replication. What moves is `p2mere-net` alone: from endpoint authority to tenant on an endpoint Murm owns.
- **Half of this already exists.** `Transport` has four implementations (iroh through p2mere-net, memory, Reticulum, I2P), `Alpn` maps per carrier, and `SyncLane` runs catch-up sync over any of them. Off iroh there is no live sync, no peer finding and no carrier facts.

So the work splits in two. **Part A** moves endpoint ownership: mechanical, wire-identical, four steps. **Part B** is the "one session layer" item your layers plan left open: it changes behaviour and needs rulings first.

This was a read-only audit. Nothing was compiled or run.

## Audit: who builds the endpoint today

p2mere-net builds it, and Murm borrows it back. The bind is the `Bind` message in `p2mere/p2panda-net/src/iroh_endpoint/actors/endpoint.rs`. The same actor runs the accept loop and holds the protocol table.

Murm's side is `bind_inner` in `murm/crates/transport/src/p2panda_transport.rs`. It creates a p2mere `AddressBook`, calls `Endpoint::builder(address_book…spawn()`, then asks the actor once for the raw `iroh::Endpoint` and keeps it. Each Mere ALPN and iroh-blobs are registered through `endpoint.accept`.

The file header says why: `P2pandaTransport` replaced a hand-rolled `IrohTransport` router to gain discovery, relay and hole-punching, port mapping and supervision. The consolidation plan (2026-10-28) then named it the endpoint authority. This plan reverses that sentence, so each thing it gained needs a home.

| Job the p2mere-net actor does | Detail | Home after the inversion |
| --- | --- | --- |
| Bind | `presets::Minimal`, custom relay map, two bind addresses, 5 s keep-alive, 10 s idle timeout | Murm's iroh carrier |
| Accept loop and protocol table | One loop, `set_alpns` on every registration | Murm's iroh carrier |
| ALPN salt | `accept` and `connect` hash every ALPN with the network id | Murm's iroh carrier, same bytes |
| Address lookup | `AddressBookDiscovery` resolves ids from the address book and publishes this node's signed address into it | p2mere-net exports it; the host passes it to iroh's builder |
| Dial by node id | Address book first, then an observed-address cache (4096 entries, 30 min) | Stays in p2mere-net for its own dials |
| Outcome reports | Failed and successful connections update staleness in the address book | Stays in p2mere-net, fed by wrapped handlers |
| Hooks | A list, installed at bind | Collected by the host, installed by the carrier |

**The salt is the wire fact to protect.** Murm passes no network id, so every Mere ALPN and the blobs ALPN travel as `hash(alpn ++ DEFAULT_NETWORK_ID)`. A Murm dispatcher that registers plain ALPNs would stop talking to every existing peer.

## Audit: how tied p2mere-net is to iroh

Completely, by construction, and that is fine. Every networking feature (`iroh_mdns`, `discovery`, `gossip`, `sync`) enables `iroh_endpoint`, and `iroh-base` is a hard dependency. Only the address book builds without the `iroh` crate. Gossip is iroh-gossip spawned on the raw endpoint. Sync and discovery sessions hold `iroh::endpoint::Connection`.

That makes "p2mere-net over Reticulum" the wrong goal. p2mere-net is an iroh overlay, and the carrier-neutral lane already goes around it (`murm-sync`'s `StreamSync` runs the `p2mere-sync` protocol directly).

What the tenants need from the endpoint is small:

| Method on `Endpoint` | Used by |
| --- | --- |
| `node_id()`, `network_id()` | gossip, discovery, mDNS |
| `accept(alpn, handler)` | sync manager, discovery manager, gossip manager |
| `connect(node, alpn)` | sync session |
| `connect_with_config(…)` | discovery session |
| `endpoint()` (raw iroh) | gossip manager only |

So an **adopt mode** can live entirely inside `iroh_endpoint/`: the actor takes a bound `iroh::Endpoint`, skips bind, accept loop and close, and forwards registrations to the owner. Gossip, sync, discovery and mDNS do not change.

Three constraints shape it:

- **iroh 1.5.0 fixes hooks at build time, but takes address lookups after bind.** `hooks` exists only on the builder. `Builder::address_lookup` can be called repeatedly. A lookup can also be added after bind: `Endpoint::address_lookup()?.add` replays the last published data to it (`address_lookup.rs:495`, [endpoint.rs](https://docs.rs/iroh/latest/src/iroh/endpoint.rs.html)). p2mere-net installs no hooks of its own, so nothing of the overlay's is needed before bind (decision 9).
- **The address book record is signed with the node key.** `AddressBookDiscovery::new` takes the `SigningKey`. Today the p2mere handle also carries the key by value, which is what vault-lock rulings 51, 52 and 54 work around.
- **The fork loses its net crate.** The layers plan measured the fork at 51 files, +2036 −413 against upstream on 2026-11-25, with `net` at +1527 −176, and noted that most `net` patches exist so Murm can sit beside it. Decision 12 moves net's kept modules into Murm, so no patch is added and the fork keeps core, store, sync and discovery.

Local `Code/crates/p2mere` is one commit behind origin (0.12.1 against 0.12.2, the portmapper switch). Murm's lock already has 0.12.2. Pull before patching.

## Audit: Murm's layout and the backwards edge

The edge you object to is `mere-transport → murm-sync → p2mere-net → iroh`. The carrier crate cannot build without the replication net crate.

It hangs on two imports in `mere-transport`:

- `murm_sync::MunimentAddressBook` at `p2panda_transport.rs:76`, the store under p2mere's address book.
- `murm_sync::{StreamSession, …}` at `sync_lane.rs:31`. The release-log plan says `SyncLane` lives in `transport` only "because `transport` already depends on `murm-sync` for the address book".

`murm-sync` names `transport` only inside a test module. So flipping the edge is cheap: `murm-sync` depends on `mere-transport`, and `SyncLane` goes home to `murm-sync`.

`P2pandaTransport` (1,403 lines plus four submodules) does two jobs that separate cleanly:

| Carrier work, stays in `mere-transport` | Overlay work, moves to `murm-sync` |
| --- | --- |
| Bind, bind addresses, relays, port mapping | p2mere address book and its muniment store |
| Per-ALPN queues and bounded accept | mDNS and random-walk discovery |
| `P2pandaStream`, shutdown acknowledgement | Gossip, `subscribe` |
| iroh-blobs protocols and their authorizers | Topic tagging: `set_topics`, `add_topics`, `remove_topic` |
| Tickets, `peer_ticket`, `peer_paths`, `connect_raw` | `sync_parts`, `sync_overlay_topic` |
| Open-connection count, native security | `peers_for_topic`, `P2pandaOverlayHost` |
| Outside protocol registration (`protocol_endpoint` today), a carrier address store for `add_peer` and tickets | Feeding the address book from the carrier's connection outcomes |

`KnownPeer.connected` reads both sides (gossip neighbours, else the open-connection count), so it needs both handles after the split.

Overlay-only methods are called from `murm/src/gossip_sync.rs` and `resolve/src/p2panda.rs`, plus tests in `sync`. The type name `P2pandaTransport` appears in `murm` (6 files), `ocapn` (2), `resolve` (2) and `sync` (2). Outside Murm, the layers plan lists Graphshell, Isocosm and Knot-editor naming `p2mere-net` directly as of 2026-11-25. Those repos were not opened for this audit.

## Audit: the other carriers

The carrier-neutral contract exists and is in better shape than the diagram implies. What it lacks is any way for a session to describe itself.

| Piece | State |
| --- | --- |
| `Transport` trait | `connect` and `accept` by `(PeerID, Alpn)`, returning an `AsyncRead + AsyncWrite` stream |
| What `accept` reports | `AcceptedSession`: protocol, the peer only when the carrier authenticated it, `TransportKind`, ingress interface and link id |
| Protocol dispatch per carrier | iroh: salted ALPN. Reticulum: one destination per ALPN. I2P: ALPN declared inside the Noise session |
| Reliable streams on Reticulum | Present. retinue has `Channel` and `Buffer` (`reliable.rs`); `ReticulumTransport` opts in with `reliable_links`. Best-effort is the default |
| Catch-up sync on any carrier | Present. `StreamSync` plus `SyncLane`; the release-log plan records convergence over memory, Noise on TCP, Reticulum and p2panda |
| Live sync off iroh | Missing. `StreamSync` is catch-up only |
| Peer finding off iroh | Missing as a shared thing. Topics live in p2mere's address book, fed by mDNS and random-walk discovery |
| Carrier facts on a session | Missing. Nothing reports whether the stream is reliable, its frame ceiling, its rate, or whether it is metered |

The last row matters most for Part B. `StreamSyncLimits` defaults to 1 MiB frames, a 64 MiB budget and a one-minute deadline. That is an iroh-shaped default, and a caller on a radio link has only `TransportKind::Reticulum` to tell it so.

My earlier worry that retinue lacked Channel and Buffer was out of date. It has them.

## Target shape

Murm's iroh carrier binds and dispatches. The session layer mounts the overlay on it, and the overlay never binds anything.

Since D12 and D14 (2026-12-02) the overlay is a crate in Murm's workspace, `murm-overlay`, holding the p2mere-net modules Murm keeps (address book, gossip, discovery manager, mDNS) under their MIT/Apache licence (D13). It names no carrier crate: it reaches the endpoint through one small trait, and `murm-sync` supplies the `IrohTransport` side of it. Where this section says "adopt", read those modules taking the carrier's bound endpoint.

```text
session layer   murm-sync: overlay host, SyncLane, StreamSync
                  |-- murm-overlay (MIT/Apache): address book, mDNS, discovery, gossip
                  |
                  | crate dependency; at run time murm-sync hands the overlay
                  v the iroh carrier's bound endpoint and it registers on it
carrier layer   mere-transport: Transport trait
                  |-- IrohTransport  binds, accept loop, salted ALPN table
                  |-- Reticulum
                  |-- I2P
                  `-- memory
replication     p2mere-core, -store, -sync, -discovery: no carrier, below both
```

The one arrow that is not a crate dependency is the handoff of the bound endpoint: the overlay modules depend on the iroh crate, and reach the endpoint only through the carrier.

| What | Today | After |
| --- | --- | --- |
| iroh endpoint, accept loop, protocol table | p2mere-net's endpoint actor | `IrohTransport` in `mere-transport` |
| ALPN salt | p2mere-net | `IrohTransport`, same bytes, network id as a setting |
| Address book, mDNS, discovery, gossip | p2mere-net | `murm-overlay` |
| Overlay host, topic tagging | `P2pandaTransport` | `murm-sync` |
| `SyncLane` | `mere-transport` | `murm-sync` |
| `AddressBookDiscovery` | Private to p2mere-net | Stays private; adopt mode adds it to the bound endpoint |
| Crate edge | `mere-transport → murm-sync` | `murm-sync → mere-transport` |
| iroh in `mere-transport` | Hard dependency | Default-on feature |

iroh takes lookups after bind, so a host mounts in this order:

1. Bind the carrier with its own hooks and address store.
2. Create the address book and adopt the endpoint into p2mere-net, which adds its lookup.
3. Start mDNS, discovery and gossip.

## Phases

Part A changes who owns what and leaves every byte on the wire alone. Each step deletes or moves what it supersedes, so nothing waits for a cleanup phase. Run A2 before A1: it needs no fork change, proves wire identity first, and settles the dial question before the patch shape is fixed. A3 needs both. Since decision 17, A1, A3 and A4's deletion and renames land in Murm as one landing; the consumer roots follow.

**Part A: Murm owns the endpoint**

1. **A1. Move p2mere-net's kept modules into Murm.** Pull to 0.12.2. Move the address book, gossip, discovery manager and mDNS (about 5,500 lines) into a new crate, `murm-overlay` (decisions 13 and 14), with the sync manager until B4 deletes it. Files keep p2panda's shape and their MIT/Apache headers (decision 15); the supervisor comes along and the SQLite default does not (decision 16). The endpoint actor is not moved: the modules take the carrier's bound `iroh::Endpoint`, salt their own ALPNs, register exact bytes with the carrier, and add `AddressBookDiscovery` to the bound endpoint (decision 9). Address records are signed through a closure (decision 2). Outcomes and observed addresses come from the carrier's feed (decision 8). `p2mere-core`, `-store`, `-sync` and `-discovery` stay dependencies. First move isocosm's `campaign_sync.rs` and the two residue baselines (knot-editor, mere-resident) off `p2mere-net`. No adopt patch is written (decision 12). It lands with A3's edge flip.
   - Done when: the gossip, discovery, mDNS and log-sync tests pass in Murm on an endpoint the carrier bound.
   - Done when: `cargo tree -p murm-overlay` shows no `mere-transport`, no `murm-sync` and no MPL crate of Murm's.
   - Done when: dropping the overlay leaves the carrier's iroh endpoint open.
   - Done when: no manifest in the family names p2mere-net, and the fork's workspace no longer builds it.
2. **A2. `IrohTransport` in mere-transport.** A carrier that binds `iroh::Endpoint` itself. Its builder takes the seed, bind addresses, relays, network id, hooks and extra address lookups. It owns the accept loop, the salted ALPN table, bounded accept, blobs, tickets, paths and close. It keeps its own address store, fed by `add_peer` and tickets, emits an outcome for every connection (decision 8), and registers outside protocols itself in place of `protocol_endpoint()`. It sits beside `P2pandaTransport` until the flip (decision 17).
   - Done when: `IrohTransport` and today's `P2pandaTransport` open a Mere-ALPN stream to each other in both directions, and fetch a blob in both directions.
   - Done when: the carrier subset of the 20 tests in `p2panda_transport/tests.rs` passes on it, and `tests/seed_residue.rs` passes.
   - Done when: an `IrohTransport` with no overlay mounted dials a peer added by ticket.
3. **A3. Overlay host in murm-sync, and flip the edge.** The overlay type takes a bound carrier. It creates the address book, adopts the endpoint, feeds the address book from the carrier's outcomes, and starts mDNS, discovery and gossip (decisions 8 and 9). `P2pandaOverlayHost`, topic tagging, `peers_for_topic`, `sync_parts` and `SyncLane` move with it. `tests/sync_lane.rs` moves too, and `tests/seed_residue.rs` splits into a carrier half and an overlay half, since both import `murm_sync` today. SyncLane needs transport's noise feature. iroh goes behind a default-on feature in `mere-transport`.
   - Done when: `cargo tree -p mere-transport` shows no `p2mere-*` and no `murm-sync`.
   - Done when: `mere-transport` builds with `--no-default-features --features reticulum` and no iroh, iroh-blobs or iroh-tickets in its tree. The feature also gates blobs, `blob_source` and `peer_route`, which name iroh today.
   - Done when: a `JoinedSpace` on the new shape converges live with one on the old shape, and `KnownPeer` reports match for the same scenario. The old shape is a probe binary built from the commit before the flip, since the two shapes cannot share a build (decision 17).
4. **A4. Delete the old path, move the callers.** Remove `P2pandaTransport` and `p2panda_host.rs`. Update `murm`, `ocapn`, `resolve` and `sync`, then the consumer roots. Rename P2pandaStream, TransportKind::P2panda, IngressContext::p2panda() and notochord's CarrierKind::P2panda to Iroh, with no aliases (decision 10). Amend the consolidation plan's boundary sentence and the layers plan's Peer row.
   - Done when: no file in `murm` names `P2pandaTransport`.
   - Done when: every consumer root that takes `murm.git` builds against main.
   - Done when: no file in `murm`, notochord or a consumer root names `P2pandaStream`, `TransportKind::P2panda` or `CarrierKind::P2panda`.

**Part B: one session layer**

Decisions 5 and 6 are ruled, so these can follow Part A.

1. **B1. Carrier facts.** `AcceptedSession` and `OutboundSession` report four facts through IngressContext, which gains optional fields for reliable or not, frame ceiling, rate class and metered. OutboundSession gains the same context (decision 11). A carrier fills what it knows and leaves the rest absent, the rule `accepted.rs` already follows for peer identity. `SyncLane` derives `StreamSyncLimits` from facts, and the owner can override every derived value.
   - Done when: one catch-up test passes over iroh, Reticulum on TCP and retinue's lossy oracle with no limits passed by hand.
   - Done when: a stream whose facts say it may drop or reorder is refused with a named error.
2. **B2. Live mode in `StreamSync`.** After catch-up, hold the session and push new operations both ways.
   - Done when: two peers on Reticulum converge on an operation written after the session opened, with gossip off. The same test passes on I2P and iroh.
3. **B3. Peer finding off iroh.** How a host learns which peers hold a topic when there is no address book overlay.
   - Done when: a host with only a Reticulum interface joins a space and converges, given the space id and an invitation and no hand-fed route.
4. **B4. Retire the iroh-only session path.** `JoinedSpace` runs on `StreamSync` live mode. The sync manager moved in A1 is deleted, and its LogSync patches (per-instance sync id, shutdown drain, rejoin restore) go with it.
   - Done when: `murm-sync` holds no sync manager, and no consumer root names `LogSync`.
   - Done when: one convergence test runs over iroh, Reticulum and I2P by changing only the `Transport` value passed in.

## Decisions

Four gate Part A, two gate Part B, and one closes a door. All seven were ruled on 2026-12-01.

### murm_under_p2mere D1 — adopt patch now, or move `net` into Murm first

Question: Adopt patch now, or move `net` into Murm first? The layers plan has `p2mere-net` joining Murm, blocked until Graphshell, Isocosm and Knot-editor stop naming it (consolidation T2 to T5). Ruled 2026-12-01: patch now. It is additive, existing consumers keep working, and it does not wait on that order. The move stays open and gets easier. Superseded on 2026-12-02 by decision 12.

Links: area transport · draws on transport consolidation (T2 to T5) · summary patch the fork now rather than wait for the move; superseded by D12

### murm_under_p2mere D2 — who holds the node key for the address-book signature

Question: Who holds the node key for the address-book signature? Adopt mode can take a copy of the `SigningKey`, as today, or a signer callback so only the carrier holds it. Dramatis already decides which key: every carrier builder takes personae's sealed CarrierKeypair, so a master cannot reach a transport. Ruled 2026-12-01: the callback, built by the carrier over the copy iroh already holds, with p2mere taking a plain signing closure because it has no family dependency. Signing each record through custody is out: Djinn can wait on a prompt, and the record is re-signed whenever the address changes. A persona key must never sign it, or addresses link back to a root. The callback removes the by-value key that rulings 51, 52 and 54 box and zero around.

Links: area transport · governs A1 · summary the carrier builds a signing callback over its own key copy; p2mere takes a plain closure; no custody signing and no persona key

### murm_under_p2mere D3 — is the network id a carrier setting

Question: Is the network id a carrier setting? The salt must stay for existing peers. Ruled 2026-12-01: a builder setting with today's default, salted registration for Mere ALPNs, and exact registration kept for stock iroh protocols.

Links: area transport · governs A2 · summary the network id is a builder setting with today's default; Mere ALPNs salted, stock iroh protocols exact

### murm_under_p2mere D4 — is iroh optional in `mere-transport`, and does `P2pandaTransport` keep an alias

Question: Is iroh optional in `mere-transport`, and does `P2pandaTransport` keep an alias? Ruled 2026-12-01: a default-on `iroh` feature and no alias. A carrier crate that builds without iroh is the proof that iroh is one backend. Consumers track main, so an alias only delays A4.

Links: area transport · governs A3 · A4 · summary iroh becomes a default-on feature of mere-transport; no alias for P2pandaTransport

### murm_under_p2mere D5 — which facts a carrier reports, and what happens to an unreliable stream

Question: Which facts does a carrier report, and what happens to an unreliable stream? Ruled 2026-12-01: four facts (reliable, frame ceiling, rate class, metered), limits derived from them with owner override, and refusal over silent upgrade.

Links: area transport · governs B1 · summary four carrier facts, derived limits with owner override, refusal over silent upgrade

### murm_under_p2mere D6 — may topic interest ride Reticulum announces

Question: May topic interest ride Reticulum announces? p2panda's discovery hides which topics a node holds; a plain announce would publish it. Ruled 2026-12-01: announces only for spaces their owner marks public. Invitation-carried routes are the default.

Links: area transport · governs B3 · summary announces only for spaces their owner marks public; invitation-carried routes are the default

### murm_under_p2mere D7 — rule out carriers under iroh

Question: Rule out carriers under iroh. iroh 1.5.0 has `add_custom_transport` behind `unstable-custom-transports`, so I2P or Reticulum could sit below QUIC. Ruled 2026-12-01: no. `Transport` already carries both with their own admission, QUIC needs 1200-byte datagrams against Reticulum's 500, and a second path would be a duplicate.

Links: area transport · summary no carriers beneath iroh; Transport already carries I2P and Reticulum

Four more were ruled on 2026-12-01, after the plan was checked against source.

### murm_under_p2mere D8 — where the carrier gets addresses for its own dials

Question: Where does the carrier get addresses for its own dials? `Transport::connect`, `add_peer` and tickets resolve through p2mere's address book today. A bare `IrohTransport` could not dial a ticketed peer, and Mere-ALPN connections would stop feeding staleness. **Ruled 2026-12-01: a carrier-owned store.** `IrohTransport` keeps a small address lookup fed by `add_peer` and tickets, and emits an outcome for every connection. The overlay adds p2mere's address book on top and feeds it from that stream. Refines A1, A2 and A3.

Links: area transport · governs A1 · A2 · A3 · summary IrohTransport keeps its own small address store and emits an outcome per connection; the overlay's address book rides on top

### murm_under_p2mere D9 — is the two-phase mount needed

Question: Is the two-phase mount needed? iroh 1.5.0 has `Endpoint::address_lookup()?.add`, which replays the last published data, and p2mere-net installs no hooks of its own. **Ruled 2026-12-01: bind, adopt, start.** Adopt mode adds `AddressBookDiscovery` itself, so there is no export, no pre-bind overlay phase and no probe test. Refines the target shape, A1 and A3.

Links: area transport · governs A1 · A3 · summary bind, adopt, start; adopt mode adds AddressBookDiscovery itself

### murm_under_p2mere D10 — do the other p2panda names go

Question: Do the other p2panda names go? `P2pandaStream`, `TransportKind::P2panda`, `IngressContext::p2panda()` and notochord's `CarrierKind::P2panda` would outlive A4 as the names of the iroh carrier. **Ruled 2026-12-01: rename all to Iroh in A4,** with no aliases. `CarrierKind` derives no serde and is not in `ProofBinding`, so this is not a wire change. Refines A4.

Links: area transport · governs A4 · summary rename every p2panda carrier name to Iroh in A4, no aliases; not a wire change

### murm_under_p2mere D11 — where B1's four facts live

Question: Where do B1's four facts live? Three facts records exist already: notochord's `SessionFacts`, `SessionSecurityFacts` and `NoiseSessionFacts`. `IngressContext` already holds bearer detail that is absent when unknown. **Ruled 2026-12-01: extend `IngressContext`** with four optional fields, and give `OutboundSession` the same context. Refines B1.

Links: area transport · governs B1 · summary IngressContext gains four optional fields; OutboundSession gets the same context

### murm_under_p2mere D12 — how p2mere-net ends

Question: How does p2mere-net end? Decision 1 is reopened by two findings. The pieces Murm keeps are about 5,500 lines: address book 1,584, gossip 1,903, discovery manager 1,519, mDNS 527. Only one outside source file still names the crate (isocosm's `campaign_sync.rs`), plus two residue-test baselines. **Ruled 2026-12-02: move it into Murm.** After A2 the kept modules move into `murm-sync` and take the carrier's endpoint by an in-place edit. No adopt patch is written, and the fork drops its net crate (+1527 of +2036 lines). Upstream fixes to those modules are ported by hand from then on. Rewriting gossip and peer finding from scratch was the option not taken. Supersedes decision 1; refines A1, B4 and the fork constraint.

Links: area transport · replaces murm_under_p2mere D1 · governs A1 · B4 · summary the kept net modules move into murm-sync; no adopt patch; the fork drops its net crate

### murm_under_p2mere D13 — which licence the moved files carry

Question: p2mere-net is MIT OR Apache-2.0 and Murm is MPL-2.0. Which licence do the moved files carry? **Ruled 2026-12-02 (Mark): "If it comes from P2 Panda ultimately, keep it MIT Apache. P2mere is a utility fork, we don't need to relicense away from mit/apache."** And: "that helps them if they wanna look at murm for how to integrate other backends later, if this approach works." New; governs A1.

Links: area transport · governs A1 · summary files that came from p2panda keep MIT OR Apache-2.0 in Murm

### murm_under_p2mere D14 — where the moved files live

Question: Where do the moved files live? The moving set is about 12,260 lines with tests against 1,522 in `murm-sync`, and decision 13 wants p2panda's maintainers able to read it. **Ruled 2026-12-02: own crate, new name.** A crate in Murm's workspace, working name `murm-overlay`, licensed MIT OR Apache-2.0 as a whole. It depends on iroh and `p2mere-core`, `-store`, `-sync` and `-discovery`, and reaches the endpoint through one small trait; `murm-sync` supplies the `IrohTransport` side. Keeping the `p2mere-net` name, and modules inside `murm-sync`, were the options not taken. Refines decision 12, which said `murm-sync`.

Links: area transport · refines murm_under_p2mere D12 · governs A1 · A3 · summary the moved modules are their own MIT/Apache crate, murm-overlay, with no carrier dependency

### murm_under_p2mere D15 — moved files over the line ceiling

Question: Five moved files exceed Murm's 600-line ceiling (`addrs.rs` 867, discovery manager 666, sync manager 617, gossip tests 850, log-sync tests 911). Split them or keep them? **Ruled 2026-12-02: keep upstream's shape.** Each gets a line-ceiling exception saying it keeps p2panda's shape so upstream fixes port by diff. The two sync exceptions go in B4. New; governs A1.

Links: area transport · governs A1 · summary moved files keep p2panda's file shape; five line-ceiling exceptions

### murm_under_p2mere D16 — the pieces Murm does not compile today

Question: The supervisor (516 lines plus 123 in three per-module files, feature off in Murm) and the SQLite default address-book store (gates in three files; Murm opts out to keep sqlx out). Which come along? **Ruled 2026-12-02: supervisor yes, SQLite default no.** The supervisor moves behind its feature. The store trait moves, so any store can be passed in. New; governs A1.

Links: area transport · governs A1 · summary the supervisor moves behind its feature; the SQLite default store stays behind

### murm_under_p2mere D17 — the old carrier at the edge flip

Question: The plan kept `P2pandaTransport` in `mere-transport` until A4 while A3 flipped the edge to `murm-sync → mere-transport`. Both cannot hold: `P2pandaTransport` names `murm_sync::MunimentAddressBook` (`p2panda_transport.rs:76`, `:97`) and Cargo forbids the cycle. What happens to the old carrier at the flip? **Ruled 2026-12-02: delete it at the flip.** A1, A3 and A4's deletion and renames land in Murm as one landing. Old-to-new convergence is proven in the worktree against a build from before the deletion. The five consumer repos stop building against Murm main until their callers move, repo by repo, straight after. Parking it in `murm-sync`, and loosening it from `murm-sync`, were the options not taken. Contradicts the phase order as written; refines A3 and A4.

Links: area transport · governs A3 · A4 · summary P2pandaTransport is deleted in the same landing as the edge flip; consumers move after

### murm_under_p2mere D18 — seed copies iroh's bind leaves on worker stacks

Question: The overlay half of the seed residue test showed extra freed blocks holding the seed (280, 376 and 1,824 bytes) that the carrier alone never shows: 1 in 120 idle runs, then 0 in 1,100; under load, 2 of 8 processes. The source is iroh's own `Endpoint::bind`, which leaves 11 to 43 copies of the seed in the worker thread's dead stack; code that boxes a message afterwards (ractor, when a gossip handle drops) copies stale stack bytes into the heap. The old carrier bound iroh the same way, and the old test hid it inside its baseline. What do we do about the stack copies? **Ruled 2026-12-02: measure both fixes this round.** The lane tries driving bind on a short-lived thread and wiping a configurable depth of stack after bind, counts copies left on worker stacks, and keeps whichever reaches zero, as a setting. If neither does, the flip lands with the finding recorded and the fix becomes its own step. Landing first, and ruling it outside the tracker's claim, were the options not taken. New; governs the A3 landing.

Links: area transport · governs A3 · summary measure thread-bind and stack-wipe against iroh's bind-time seed copies; keep the one that reaches zero

### murm_under_p2mere D19 — blobs lost to the collector on memory stores

Question: iroh-blobs 0.103.1's collector, on its memory store, deletes any blob written while a pass runs, tagged or not: the memory store never fills the `protected` set its disk store fills on write and on tag set (`store/fs/meta.rs:382`, `:443`). A test with 4,000 filler tags, a 1 ms interval and 2,000 small puts loses a tagged blob in 10 of 10 runs on main's code. Disk-backed collecting stores are not affected. The flip did not cause it, but made the existing fetch test fail 8 runs in 40 where the old carrier failed 1. How do we close it? **Ruled 2026-12-02: our own collector.** For collecting memory stores, about 80 lines of our own mark-and-sweep over iroh-blobs' public API replace its `GcConfig`. A put or fetch holds its hash from before the bytes land until the next pass starts, and the sweep checks holds under a short lock before each delete. No fork of iroh-blobs; it lands with the flip. Backing memory stores with the disk store, making puts wait for a pass, and ledgering it for later were the options not taken. New; outside this plan's subject, recorded here because it lands with A3.

Links: area transport · governs A3 · summary collecting memory blob stores run Murm's own collector with holds; iroh-blobs is not forked

## Findings

Verified against source during the audit.

- 2026-12-01: iroh 1.5.0 takes address lookups after bind. `hooks` exists only on the builder; `Builder::address_lookup` can be called repeatedly; `Endpoint::address_lookup()?.add` replays the last published data to the new lookup (`address_lookup.rs:495`, `endpoint.rs:1520`). p2mere-net installs no hooks of its own.
- 2026-12-01: the p2mere-net modules Murm keeps total about 5,500 lines: address book 1,584, gossip 1,903, discovery manager 1,519, mDNS 527 (`p2mere/p2panda-net`, 0.12.1, non-test lines). The two modules that are replaced, not kept: endpoint 1,900 (by the iroh carrier, A2) and sync manager 2,455 (by `StreamSync` live mode, B4).
- 2026-12-01: `P2pandaTransport` is named in `murm` (6 files), `ocapn` (2), `resolve` (2) and `sync` (2). Outside Murm, a later count of files naming it: turnstone 16, gemot 14, graphshell 14, isocosm 9, knot-editor 9.
- 2026-12-01: `mere-transport` depends on `murm-sync` through two imports: `murm_sync::MunimentAddressBook` (`p2panda_transport.rs:76`) and `murm_sync::{StreamSession, …}` (`sync_lane.rs:31`). `murm-sync` names `transport` only inside a test module.
- 2026-12-01: `CarrierKind` derives no serde and is not in `ProofBinding`.
- 2026-12-02: outside Murm, only one source file still names `p2mere-net` (isocosm's `campaign_sync.rs`), plus two residue-test baselines (knot-editor, mere-resident).
- 2026-12-02 (A2): p2mere-net's `hash_protocol_id_with_network_id` is private (`p2mere-net` 0.12.2 `lib.rs:323`), so the salt cannot be compared by calling it. `IrohTransport` computes BLAKE3(alpn ++ network id) itself (`iroh_transport/network.rs`); tests pin it against `p2panda_core::Hash::digest` and against the ALPN negotiated with a `P2pandaTransport` in both directions (`iroh_transport/tests/interop.rs`).
- 2026-12-02 (A2): today every ALPN Murm registers or dials is salted, the blobs ALPN and `connect_raw` included. `IrohTransport` salts the same set; only `accept_protocol_exact` and `connect_exact` use exact bytes.
- 2026-12-02 (A2): iroh 1.5.0 ships `address_lookup::memory::MemoryLookup`; it is the carrier's address store (D8), fed by `add_peer` and tickets.
- 2026-12-02 (A2): `BlobStore::fetch_from` and `fetch_from_named` take `&impl RawConnect`. Both carriers and an `Arc` of either implement it, because graphshell (`iroh_blob.rs`) and distillery (`courier.rs`) pass `&Arc<P2pandaTransport>`.
- 2026-12-02 (A2): the seed residue test caught a 73,728-byte block holding the seed when freed, in 3 of 5 runs of the new transport and never in its baseline. It was the outcome feed's broadcast ring (256 slots of 288 bytes): tokio moves empty slots off the stack, and an empty `Option<ConnectionOutcome>` carried about 260 uninitialised bytes. Records now ride in an `Arc` (`iroh_transport/outcome.rs`), and the block is gone over 30 runs. The seed itself was seen in the ring in one session's runs and not reproduced in 60 others; the copying of stack bytes was shown in all.
- 2026-12-02 (A2): inbound outcomes are recorded only once a peer is authenticated; an attempt that fails before the handshake names no peer. Observed addresses are reported in outcomes and not used for dialling; a fallback cache of them belongs to the overlay.
- 2026-12-02 (A2): `IrohTransport` has no accessor for the raw `iroh::Endpoint`. The overlay needs one, or a dial-through method, to run iroh-gossip on it (A1, A3).
- 2026-12-02 (A1 assessment): at 0.12.2 the moving set is about 12,260 lines with tests: address book 1,623, discovery 1,574, gossip 2,753, mDNS 723, sync manager 3,668, shared helpers 1,568 (`addrs`, `codec`, `utils`, `watchers`), and two endpoint pieces 355 (`user_data.rs`, `discovery.rs`). 0.12.2 differs from 0.12.1 only in the endpoint module and `test_utils.rs`.
- 2026-12-02 (A1 assessment): the moved code asks little of the endpoint: `node_id`, `network_id`, the raw `iroh::Endpoint` (one use), `accept` (three sites: discovery, gossip, sync), `connect` and `connect_with_config` (one each), the salt function (gossip), and connection outcomes, which the endpoint actors report to the address book today.
- 2026-12-02 (A1 assessment): the fork's umbrella crate depends on net with default features (`p2panda/Cargo.toml`), so it loses that module when the fork drops net. Distillery's one hit for the name is a string in a JSON receipt, not a use.
- 2026-12-02 (A3): the old endpoint actor dialled a peer by id from the address book and then from addresses observed on authenticated inbound connections (`p2mere-net` 0.12.2 `iroh_endpoint/actors/endpoint.rs:267`). The overlay host keeps that order for Mere ALPN dials.
- 2026-12-02 (A3): `murm-overlay`'s seam is one trait, `Carrier`: hand over the endpoint, report the network id, mount a protocol, withdraw it, dial an address, stream connection outcomes. Withdrawing is needed because the carrier, not the overlay, now owns the protocol table.
- 2026-12-02 (A3): notochord's `CarrierKind::P2panda` is in Dramatis; `TransportKind::Iroh` maps to it until that repo renames it (D10).

## Progress

2026-12-02: plan filed; A2 started in worktree murm-iroh-carrier (branch iroh-carrier).

2026-12-02: A2 landed (`8e3b3db`, merging `05f632d`, `d925675`, `8a0e20f`). `IrohTransport` in `crates/transport/src/iroh_transport/`, shared pieces in `iroh_carrier/`. All four A2 done-conditions pass: stream and blob interop with `P2pandaTransport` both ways, the carrier subset of the transport tests ported, a bare carrier dials a ticketed peer, seed residue adds nothing beyond its baseline. Left as overlay-only for A3: the mDNS, gossip, topic and killed-peer tests. Not yet run on the new carrier: the authorized and scoped blob fetch tests.

2026-12-02: A1 assessed; D13 to D17 ruled. A1, A3 and A4 start in worktree murm-overlay-flip (branch overlay-flip).

## Risks, and what this leaves alone

Part A touches no wire format, protocol id or stored format, and no code in retinue, the Reticulum and I2P carriers, or the Replication crates.

| Risk | Where it bites | Guard |
| --- | --- | --- |
| Two accept loops on one endpoint | A1, if adopt mode still spawns p2mere's loop. Inbound connections get stolen at random | A1's both-modes test run |
| Plain ALPNs on the wire | A2, if the salt is missed. Old and new hosts cannot connect | A2's old-to-new stream and blob test |
| The address book goes stale | A2 and A3, if the carrier's outcome feed misses a connection or the overlay drops a report. `KnownPeer` docs record this failure from 2026-08-03 | A3's matching `KnownPeer` reports |
| A second copy of the key | A1, if adopt mode takes the `SigningKey` | Decision 2, then `seed_residue` |
| Moved code drifts from upstream | Upstream fixes to the four moved modules stop arriving by merge | Port by hand at each upstream intake; UPSTREAM.md lists the moved modules |
| Two session paths for longer | Part B stalls after B1 and `JoinedSpace` and `StreamSync` both stay | B4's done-condition is the deletion |

**Limits of this audit.** It read `murm`, `p2mere`, `retinue` and `mere/design_docs`. It did not open Graphshell, Isocosm, Knot-editor, Turnstone or Gemot, beyond a later count of files naming P2pandaTransport: turnstone 16, gemot 14, graphshell 14, isocosm 9, knot-editor 9. It read p2mere at 0.12.1.

**Read for this plan**

- `murm/crates/transport/src/`: `lib.rs`, `transport.rs`, `alpn.rs`, `accepted.rs`, `p2panda_transport.rs`, `p2panda_transport/bind.rs`, `p2panda_host.rs`, `sync_lane.rs`, `reticulum_transport.rs`, `reticulum_transport/stream.rs`, `i2p_transport.rs`
- `murm/crates/sync/src/`: `lib.rs`, `stream_sync.rs`, `joined_space.rs`
- `p2mere/p2panda-net/`: `Cargo.toml`, `src/iroh_endpoint/` (`builder.rs`, `api.rs`, `config.rs`, `actors/endpoint.rs`, `discovery.rs`, `hooks.rs`, `user_data.rs`), and `UPSTREAM.md`
- `retinue/crates/retinue/src/`: `reliable.rs`, `channel.rs`, `endpoint/stream.rs`
- `retinue/design_docs/`: `2026-11-25_repository_layers_plan.md`, `2026-10-28_transport_consolidation_plan.md`
- `mere/design_docs/.../2026-11-03_release_log_plan.md` (D7, D8, R3)
- iroh 1.5.0 [endpoint.rs](https://docs.rs/iroh/latest/src/iroh/endpoint.rs.html) and the [p2panda-net docs](https://docs.rs/p2panda-net) on docs.rs

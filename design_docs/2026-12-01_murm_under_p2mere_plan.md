# Murm under p2mere: audit and implementation plan

**Status (2026-12-08):** landed. Part A landed by 2026-12-04: p2mere 0.13.0 is published, and Murm, Eidetic and the nine fork consumers are on main (see Progress). Notochord's `CarrierKind::P2panda` is `Iroh` since Dramatis `f44e126`. Part B landed 2026-12-07: B1 (with decision 36), B2 (with decision 37), B3 (with decisions 38 to 41) and B4 (with decisions 42 to 45), B4 as one family landing (D45). A4's last item, the consolidation and layers plan amendments in Retinue, landed 2026-12-08.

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

Question: The overlay half of the seed residue test showed extra freed blocks holding the seed (280, 376 and 1,824 bytes) that the carrier alone never shows: 1 in 120 idle runs, then 0 in 1,100; under load, 2 of 8 processes. The source is iroh's own `Endpoint::bind`, which leaves 11 to 43 copies of the seed in the worker thread's dead stack; code that boxes a message afterwards (ractor, when a gossip handle drops) copies stale stack bytes into the heap. The old carrier bound iroh the same way, and the old test hid it inside its baseline. What do we do about the stack copies? **Ruled 2026-12-02: measure both fixes this round.** The lane tries driving bind on a short-lived thread and wiping a configurable depth of stack after bind, counts copies left on worker stacks, and keeps whichever reaches zero, as a setting. If neither does, the flip lands with the finding recorded and the fix becomes its own step. Landing first, and ruling it outside the tracker's claim, were the options not taken. New; governs the A3 landing. **Outcome 2026-12-02: neither reaches zero.** Over three runs of 20 binds each, the count of binds leaving no seed copy on any worker stack was 6, 1 and 1 with bind on its own thread, 0, 0 and 0 with the wipe, 1, 3 and 0 with both, and 0 with neither; a copy stays on a second worker, written by tasks iroh spawns during bind. A first measurement gave 14, 8 and 9: the instrument planted its control on a worker and zeroed 16 KiB of that worker's dead stack doing so (corrected in `b1fdcfa` on the branch, see Findings). Both settings exist on `IrohTransportBuilder` (`bind_on_own_thread`, `wipe_after_bind`) and default off; the fix is its own step.

Links: area transport · governs A3 · summary measure thread-bind and stack-wipe against iroh's bind-time seed copies; keep the one that reaches zero

### murm_under_p2mere D19 — blobs lost to the collector

Question: iroh-blobs 0.103.1's collector deletes tagged blobs written while a pass runs. It lists stable tags before temp tags (`store/gc.rs:51`, `:58`), so a tag set and temp-tag drop between the two listings leaves the blob unmarked, and its memory store protects nothing written during a pass. A test with 4,000 filler tags, a 1 ms interval and 2,000 small puts loses a tagged blob in every run, on the memory store and the disk store alike. The flip did not cause it, but made the existing fetch test fail 8 runs in 40 where the old carrier failed 1. How do we close it? **Ruled 2026-12-02: bump to 0.105 and drop our guards.** iroh-blobs 0.105.0 lists temp tags first and fills the protected set in both stores; `mere-transport` requires `0.105` and `bao-tree 0.17`, the hold set is removed, and `blobs/gc_race.rs` is the regression test with no guard of ours. Two earlier rulings the same day are superseded: "our own collector" could not be built (iroh-blobs has no public delete), and "park tags; memory stores go to disk" rested on the claim that disk stores were safe, which the test disproved. Keeping 0.103.1 with parked temp tags, and ledgering it, were the options not taken. New; outside this plan's subject, recorded here because it lands with A3.

Links: area transport · governs A3 · summary iroh-blobs 0.105 is the floor; the blob store adds no collection guard of its own

### murm_under_p2mere D20 — four small upstream p2panda fixes

Question: p2panda upstream has 25 commits since the fork's base (`6d2379a4`); none changes a wire or stored format or bumps iroh. Four are small: the gossip manager dies for good when a message arrives for a topic with no subscriber yet (`ba97a823`, 4 source lines, in code now in `murm-overlay`); SQLite rollback when the runtime shuts down mid-transaction (`acbf33a9`, 28 lines); key ordering on bytes (`5c49a742`, 1 line); `hpke-rs` 0.8.1 (`601525a2`). Which do we take? **Ruled 2026-12-02: all four.** The gossip fix is ported by hand with its test into `murm-overlay` on the flip branch; the other three merge into p2mere `main` and are noted in `UPSTREAM.md`. Gossip only, and none, were the options not taken. Applies D12's port-by-hand rule.

Links: area transport · governs A1 · summary the four small upstream p2panda fixes are taken; the gossip one by hand into murm-overlay

### murm_under_p2mere D21 — upstream's sync session rewrite

Question: p2panda upstream rewrote its sync sessions (`6f94e9ad`, about 1,100 source lines) and fixed four bugs on top: leaked sessions (`065a51f5`), operations dropped when a channel fills (`c1a7282d`), one closed handle failing all others (`501b20b5`), resubscribe replaying old data (`289a77ed`). It removes `p2panda_sync::manager`, which `murm-overlay`'s sync code depends on, so the fork cannot merge upstream `p2panda-sync` again unless `murm-overlay` takes the rewrite too. It overlaps the fork's shutdown-drain, rejoin-restore and per-instance sync id patches. B4 deletes this code. What do we do with it? **Ruled 2026-12-02: take it in this landing.** The rewrite is ported into `murm-overlay` on the flip branch, upstream `p2panda-sync` merges into the fork, the three fork guarantees are re-proven on the new sessions, and the flip's verification is redone on top. Leaving it for B4 to delete, and taking it as its own step after the flip, were the options not taken. Refines A1 and the A3 landing; B4 still deletes the sync manager.

Links: area transport · governs A1 · A3 · B4 · summary upstream's sync session rewrite and its four fixes land with the flip; the fork's sync guarantees are re-proven on it

### murm_under_p2mere D22 — unreleased iroh fixes

Question: Every iroh-family crate resolves to its newest release (iroh 1.5.0, iroh-blobs 0.105.0, iroh-gossip 0.103.0, irpc 1.0.0). Three fixes are merged upstream and unreleased: iroh #4729 (socket maps keyed with a random hasher), iroh #4645 (connections keep failing after the kernel refuses one segmented send), irpc #180 (a length prefix alone commits 16 MiB per stream; Murm exposes no remote irpc channel). Taking them needs a `[patch.crates-io]` in Murm and in each of the five consumer repos. How do we take them? **Ruled 2026-12-02: wait for the releases.** No manifest changes; fresh resolves pick them up. They go in the upstream ledger with the release to re-check. Patching iroh, or iroh and irpc, to git main were the options not taken. iroh-blobs' unreleased collector rewrite (#349) is not taken either. New.

Links: area transport · summary unreleased iroh and irpc fixes arrive by release, not by patch

### murm_under_p2mere D23 — segmentation offload on Windows

Question: iroh #4708 is open with no fix in any version: on Windows with segmentation offload on (iroh's default), replies on an accepted connection are silently lost when the two endpoints also hold a connection the other way. The reporter's loopback repro on iroh 1.5.0 lost 246 of 300 rounds with offload on and 0 of 300 with it off; Linux lost none. Murm's overlay connects both ways by design and never set the flag. What should `IrohTransport` do? **Ruled 2026-12-02: a setting, off on Windows.** `IrohTransportBuilder` gains a segmentation offload setting, default off on Windows and on elsewhere, with a both-ways loopback test through `IrohTransport` that records the loss with it on and off. Numbers that disagree with the reporter's come back as a question. iroh's default everywhere, measuring first, and ledger only were the options not taken. New; lands on the flip branch. **Outcome 2026-12-02: not reproduced here; the default stands.** On this Windows 11 laptop (build 26320) `tests/both_ways.rs` lost 0 of 300 replies in every mode, release build, through `IrohTransport` and through the issue's own bare-iroh setup; the reporter's 246 of 300 was on build 26200. Whether Windows did segmented sends in those runs could not be told: noq's I/O count is always 0. Put back as a question, **ruled again 2026-12-02: off on Windows, as ruled.** iroh's default everywhere, and dropping the setting, were the options not taken.

Links: area transport · governs A3 · summary segmentation offload is a carrier setting, off by default on Windows

### murm_under_p2mere D24 — the fork's net crate in the 0.8.2 intake

Question: D21's rewrite moves session handling out of `p2panda-sync` into upstream's net crate and deletes `p2panda_sync::manager`. The fork's own `p2panda-net` cannot compile against the new `p2panda-sync` unless it takes the rewrite too. D12 says the fork drops its net crate; isocosm, knot-editor and graphshell's mere-resident still name `p2mere-net`. What happens to the fork's net crate in this intake? **Ruled 2026-12-02: drop it now.** The fork merges upstream through `5c49a742` and removes `p2panda-net` and the umbrella crate that needs it (no family repo names the umbrella). The rewrite is ported once, into `murm-overlay`. The three repos keep resolving `p2mere-net` 0.12.2 from crates.io until their callers move. Keeping it and porting twice was the option not taken. Applies D12; refines A1's order (the fork drops net before those three callers move).

Links: area transport · governs A1 · A4 · summary the fork drops its net crate and umbrella in the 0.8.2 intake; the rewrite is ported only into murm-overlay

### murm_under_p2mere D25 — the fork release number

Question: All p2mere crates share one version (0.12.2); the last upstream intake was 0.12.0. Nine repos name `p2mere-core` at 0.12.x (distillery, eidetic, gemot, graphshell, isocosm, knot-editor, mere, retinue, turnstone). Which number carries this intake? **Ruled 2026-12-02: 0.13.0.** `p2mere-sync` loses a public module, so the minor moves. Published `p2mere-net` 0.12.2 keeps building against sync 0.12.2. Each of the nine repos has two copies of `p2mere-core` in a build that also takes Murm until its requirement moves to 0.13. Publishing to crates.io waits for a separate go-ahead. 0.12.3 was the option not taken. New.

Links: area transport · governs A4 · summary the fork's 0.8.2 intake is p2mere 0.13.0; nine repos move their p2mere requirement when they next take Murm

### murm_under_p2mere D26 — fork sync patches against upstream's rewrite

Question: Upstream's rewrite deletes `poller.rs`, where the fork's shutdown drain lives, rewrites the topic manager, where rejoin restore lives, and adds its own graceful close (`289a77ed`). The fork has a test for each guarantee: store released on shutdown, idle shutdown returns promptly, live sessions drained with their final event, a late manager syncs over an active overlay. Where upstream's code and a fork patch cover the same ground, which wins? **Ruled 2026-12-02: upstream's, if the fork's test passes.** The rewrite is ported, the fork's guarantee tests run on it unpatched, and a fork patch is re-ported only where its test fails. Each dropped patch is named with the test that replaced the need for it. Re-porting every patch, and stopping at each overlap, were the options not taken. Refines D21.

Links: area transport · governs A1 · summary on the sync rewrite a fork patch is re-ported only where its guarantee test fails unpatched

### murm_under_p2mere D27 — stickleback holds the fork at 0.12

Question: eidetic's `stickleback` requires p2mere `"0.12.1"`, which excludes 0.13.0, so Murm's graph carries two copies of core, store and encryption and `murm-sync` fails on mismatched types. Against 0.13.0, with only its four bounds changed, `stickleback` passes 104 unit and 5 integration tests (eidetic `3c38baf`, all features). How does it move? **Ruled 2026-12-02: an eidetic worktree, landing together.** One commit sets the four bounds to `>=0.13.0`; Murm's branch builds against it through a local, uncommitted patch; eidetic main moves in the same step as the p2mere publish and the Murm landing, after the publish go-ahead. Loosening eidetic main first, and renumbering the fork 0.12.3 (reversing D25), were the options not taken. New; refines D25.

Links: area transport · governs A3 · A4 · summary stickleback's fork bounds move to 0.13 in an eidetic worktree that lands with the p2mere publish and Murm

### murm_under_p2mere D28 — when the eight fork consumers move

Question: D25 said a repo would carry two copies of `p2mere-core` until a one-line edit per crate. That understated it: once eidetic main moves to 0.13.0, a repo that passes fork types through `stickleback` can stop compiling on a fresh resolve until its own bounds move. Files using both: gemot 33, graphshell 11, distillery 10, knot-editor 8, mere 2; isocosm, turnstone and retinue 0. D17 let turnstone, gemot, graphshell, isocosm and knot-editor break at the flip and move after; distillery, mere and retinue were not in it. How do the eight move? **Ruled 2026-12-02: prepare all eight first.** Each repo gets a worktree with its bounds and callers moved and compiling before anything is published; then eidetic, p2mere, Murm and the eight land in one window. Break then fix forward, and preparing only the three new ones, were the options not taken. Supersedes D17's "consumer repos move straight after"; D17's deletion of `P2pandaTransport` at the flip stands.

Links: area transport · replaces part of murm_under_p2mere D17 · governs A3 · A4 · summary all eight fork consumers are moved and compiling in worktrees before the publish; everything lands in one window

### murm_under_p2mere D29 — StreamSync when accept is slow

Question: `StreamSync` fed `accept` through a 4,096-slot broadcast channel. Past that the oldest operations were dropped, the session still ended `Ok`, and `StreamSyncOutcome::lagged` counted the loss. Upstream's rewritten protocol takes a bounded mpsc sender and waits for room, so a slow `accept` slows the session and its peer, nothing is dropped and `lagged` could only be 0. `accept` already ran inside the session deadline (60 s by default); a session that used to finish with losses can now end in `Deadline`. `lagged` is read in Turnstone (`reticulum_graph.rs:168`, `:398`) and asserted 0 in one gemot test. From reading, not measured. What should `StreamSync` do? **Ruled 2026-12-02: wait, remove `lagged`.** The field goes, with a Murm test that a slow `accept` past 4,096 operations loses none; Turnstone's two branches and gemot's assertion go in their D28 worktrees. Keeping the field at 0, and forwarding into the old broadcast to keep dropping, were the options not taken. Refines D21.

Links: area transport · governs A3 · B4 · summary StreamSync applies backpressure and StreamSyncOutcome loses its lagged field

### murm_under_p2mere D30 — the D29 test in debug builds

Question: D29's test sends 5,096 operations past a stalled `accept`. In a plain debug build it ends in `StreamSync`'s 60 s deadline: decoding checks an Ed25519 signature several times per operation, about 25 ms each. With only `curve25519-dalek` optimised in dev builds it passes 3/3 in about 3.5 s, and with the old lossy channel put back it fails 3/3. How is it committed? **Ruled 2026-12-02: optimise dalek in dev.** The full-size test goes in, with `[profile.dev.package.curve25519-dalek] opt-level = 3` in Murm's root manifest beside the emissary-core entry. A smaller backlog under `cfg(test)`, and an ignored full-size test, were the options not taken. Applies D29.

Links: area transport · governs A3 · B4 · summary Murm's dev profile optimises curve25519-dalek so the D29 backlog test runs at full size

### murm_under_p2mere D31 — an overlay withdraws only its own protocols

Question: `dropping_the_overlay_leaves_the_carrier_up` failed 12/30 on the sync rewrite port and 10/30 on the build before it: it dials straight after the drop, and the mount goes 4 to 26 ms later with its last clone. Withdrawal was by protocol name, so a `handle()` or `sync_parts()` clone that outlives its overlay removed the gossip of the next overlay on the same carrier (3/3). Six of the eight consumer repos call `sync_parts()`; whether any remounts this way was not checked. What changes? **Ruled 2026-12-02: withdraw only its own.** `Carrier::accept` returns a `RegistrationId` and `Carrier::stop_accepting` takes it; `IrohTransport::accept_protocol_exact` returns the id and `stop_registration` withdraws only that one. The held-clone case becomes a test, and the intermittent test waits up to 10 s for the refusal. Unmounting as soon as `IrohOverlay` drops, and fixing only the test, were the options not taken. New.

Links: area transport · governs A2 · A3 · summary a mount's late drop leaves a newer overlay's protocols on the same carrier alone

### murm_under_p2mere D32 — log sync tests and parallel sessions

Question: `e2e_log_sync` hung (1/150 runs on the rewrite and on the build before it, 17/150 with D30's faster signing) waiting for Alice's live message on Bob's session 0. Gossip starts further sessions between the same two peers, the live message arrives on whichever delivers first, and the others drop the duplicate. `e2e_three_party_sync` failed the same way when another session's event came first. How is it fixed? **Ruled 2026-12-03: match by peer, in any session.** Both tests wait, up to 10 s, until each expected event (by operation hash where there is one) has arrived from one of its expected peers, in any session and order; 150/150 each on the D30 build. One live session per pair of peers, and a test-only switch stopping gossip-started sessions, were the options not taken. New.

Links: area transport · governs A3 · summary overlay tests expect events from a peer in any session, since peers can hold several sessions at once

### murm_under_p2mere D33 — Inker and the flip

Question: Inker is not one of D28's eight, but one test (`crates/fleece/tests/eidetic_peer_transfer.rs`) binds two `P2pandaTransport` peers and checks `TransportKind::P2panda`, so it stops compiling when Murm's main flips. Its library code does not use the type. Dramatis, woodshed and cleromancy use only Eidetic crates the fork does not reach. **Ruled 2026-12-04: add Inker as a ninth.** It gets a `p2mere-0.13` worktree, the test moves to `IrohTransport`, and it lands in the same window. Leaving the test to break and fixing it after the landing was the option not taken. Refines D28.

Links: area transport · refines murm_under_p2mere D28 · governs A4 · summary Inker's one test moves with the eight and lands in the same window

### murm_under_p2mere D34 — Turnstone's peer probes and murm-sync

Question: Turnstone's `g5_peer` and `h6_transfer_peer` bins took the overlay's mDNS through `P2pandaTransport`; on `IrohTransport` it comes from `murm-sync`, which their required features (`native`; `native`, `web`) do not pull in. `h7_sync_peer` already gets it through its own feature (`personal-sync`). **Ruled 2026-12-04: a probe feature.** `peer-probes = ["native", "dep:murm-sync"]` is the bins' required feature (H6 adds `web`), so `native` builds stay as they were. Adding `murm-sync` to `native`, dropping mDNS from the probes, and an mDNS lookup on the carrier were the options not taken. New.

Links: area transport · governs A4 · summary Turnstone's G5 and H6 probes reach murm-sync through their own feature

### murm_under_p2mere D35 — Moot's OCapN co-op adapter

Question: mere-moot's `ocapn-coop` feature (graphshell `host/ports/moot/src/ocapn_coop.rs`, 526 lines, with an isolated harness at `host/testing/moot-ocapn-coop` whose tests had not compiled since 2026-11-12) let remote peers view and change one collection through the host's live OCapN object, with the host signing accepted changes as their author and the submitter kept only in a local receipt. Under p2mere each member with a Write grant signs their own operation and log sync carries it, so the adapter was a second write and live-update path that drops submitter provenance from the durable history. Nothing turned the feature on. **Ruled 2026-12-04: delete the adapter.** The adapter, its feature, its three optional dependencies, the harness and their doc references go; git keeps them. `murm-ocapn` stays, for invoking live objects that are not replicated logs (devices, instruments, tasks). Moving the harness tests into mere-moot behind the feature, and keeping the adapter with the submitter as durable author, were the options not taken. New.

Links: area transport · summary Moot collections change only through members' own signed operations; OCapN is for live objects

### murm_under_p2mere D36 — the setup deadline on slow carriers

Question: B1 derives `StreamSyncLimits` from carrier facts, but the lane's setup deadline (`SetupLimits::timeout`, 10 seconds by default, covering establishment, security and admission) stayed owner input. Over the lossy oracle at 20% loss and up to 40 ms delay each way, the Noise handshake missed it in 3 of 3 runs. Should the rate class set it too? **Ruled 2026-12-07: derive it too.** The lane raises its `SetupLimits` timeout to a floor per rate class (constrained 60 seconds, narrowband 300, the gate's ceiling), and `StreamSyncOverrides::setup_timeout` replaces the result. The handshake's byte and frame budgets do not move. A dial's deadline starts before the carrier opens a stream, so `Transport` gains a provided `carrier_context()`, what a carrier knows before dialing (the default knows nothing); a dial reads it to size setup, and refuses an unreliable carrier without dialing. Leaving the deadline for a radio lane's owner to raise by hand was the option not taken. Refines B1.

Links: area transport · governs B1 · summary the rate class sets a floor under the setup deadline; Transport::carrier_context sizes a dial before it opens a stream

### murm_under_p2mere D37 — bounds on a live session

Question: B2 holds a `StreamSync` session open after catch-up. One deadline and one read budget (64 MiB on broadband) cover a whole session, so a live session would meet them and end. How is a live session bounded? **Ruled 2026-12-07: a budget per window.** Catch-up keeps its deadline and budget. Once live there is no session deadline, and the read budget renews at the start of every deadline-length window, so a live peer may send at most the budget per window; the frame ceiling is unchanged and the owner closes the session. One budget for the whole session, ending it when spent so the caller reopens, and no bound past the frame ceiling once live, were the options not taken. Governs B2.

Links: area transport · governs B2 · summary catch-up keeps its deadline and budget; live sessions have no deadline and read at most the budget per window

### murm_under_p2mere D38 — where a Reticulum sync session names its space

Question: B3 needs a Reticulum-only host to reach the holders of a space. Destination names are announced, and an ALPN becomes a destination name, so a per-space ALPN would announce the space id (D6 allows that only for public spaces). Where does a session say which space it is for? **Ruled 2026-12-07: inside Noise.** Holders serve one protocol, `murm/sync/v1`, for every space; the dialer sends the 32-byte space id as its first bytes after the handshake, once the holder has proved the key the invitation names. A holder that does not serve the space closes the stream exactly as it does for a peer its rule refuses. One announce per node, naming no space. A destination per space was the option not taken. Governs B3.

Links: area transport · governs B3 · summary one space sync protocol per node; the space id travels inside Noise after the holder proves its key

### murm_under_p2mere D39 — what an invitation's Reticulum route holds

Question: A Reticulum destination hash cannot be computed from a `PeerID`, because the identity also holds an X25519 key. What does an invitation carry so a joiner can dial without having heard an announce? **Ruled 2026-12-07: the holder's full public identity**, 64 bytes (`x25519 ++ ed25519`). It yields the peer id (the Ed25519 half, which is the Mere master key) and every destination hash, so the joiner asks the network for a path instead of waiting for the next periodic announce. A destination hash plus peer id (tied to one service), and the TCP address mere-cli's `Card` carries today (a hand-fed route), were the options not taken. Governs B3.

Links: area transport · governs B3 · summary an invitation carries the holder's 64-byte Reticulum identity; the joiner requests a path

### murm_under_p2mere D40 — where the route format lives, and whether it is signed

Question: Does Murm define a space invitation, or only the route an invitation carries? Is the route signed? **Ruled 2026-12-07: an `rns:` form in resolve's `Hint` grammar, unsigned.** `rns:<128 hex>` joins `peer:`, `noise+tcp://`, `i2p:` and `onion:`; the type is `transport::RnsRoute`. Applications keep their own invitations (Graphshell's `Invitation`, Gemot's grants, cabal keys) and carry hints in them. A route is a hint: the Noise check against the key the invitation names is the proof, so a forged route only fails to connect. A Murm `SpaceInvitation` type was the option not taken. Governs B3.

Links: area transport · governs B3 · summary routes are unsigned rns: hints inside the application's own invitation

### murm_under_p2mere D41 — how a public space is found

Question: D6 allows announces for spaces their owner marks public. What do they look like? **Ruled 2026-12-07: an extra announce.** Holders of a public space also announce `murm/space/v1/<space id hex>`, a name they announce but do not serve; a joiner watches that name and dials the space sync protocol of whoever announced it, with no invitation. Deferring public discovery was the option not taken. Governs B3.

Links: area transport · governs B3 · summary public spaces add an announce-only name a joiner watches; sessions still run on murm/sync/v1

### murm_under_p2mere D42 — where a joined space finds its peers

Question: B4 runs `JoinedSpace` on `StreamSync` live mode over any `Transport`. The overlay's sync manager found peers as gossip neighbours on the space's gossip topic, which exists only on iroh. Where does a joined space get its peers? **Ruled 2026-12-07: a `PeerSource` trait.** A joined space takes a source of peer up and down events: on iroh, today's gossip neighbours, so iroh consumers behave as now; off iroh, invitation routes (D39) and public-space announces (D41). Peers that dial in are added as well. Caller-fed peers only was the option not taken. Governs B4.

Links: area transport · governs B4 · summary a PeerSource feeds a joined space: gossip neighbours on iroh, routes and public announces elsewhere

### murm_under_p2mere D43 — how inbound sessions reach their lane

Question: Lanes are scoped to a kind and a space, and several lanes share one space (Gemot's moot lanes). Today each lane has its own salted ALPN on iroh. **Ruled 2026-12-07: one host protocol.** Every lane on every carrier runs on `murm/sync/v1`; the dialer sends BLAKE3 of the lane id, not the raw space id, inside the secured session, which extends D38 from spaces to lanes. One accept loop per host dispatches to the joined lane. This changes the sync wire on iroh, so old and new builds do not sync with each other. Keeping per-lane ALPNs on iroh was the option not taken. Governs B4.

Links: area transport · governs B4 · summary one murm/sync/v1 accept loop per host; the lane key is BLAKE3(lane id) inside the secured session; an iroh wire break

### murm_under_p2mere D44 — relay between peers

Question: The overlay's sync manager forwarded an operation received on one live session to the topic's other live sessions, deduplicated per session, so a partial mesh converged live. `StreamSync` live mode is point to point. **Ruled 2026-12-07: relay with dedup.** A joined space forwards what it accepts to its other live peers that have not seen it. Point-to-point only was the option not taken. Governs B4.

Links: area transport · governs B4 · summary a joined space relays accepted operations to its other live peers, deduplicated per session

### murm_under_p2mere D45 — how consumers move off the old path

Question: `JoinedSpace` has callers in Murm, Gemot, Graphshell, Distillery, Isocosm, Knot-editor and Turnstone, and Isocosm's campaign sync names `LogSync` directly. **Ruled 2026-12-07: one family landing,** as Part A did: Murm's new `JoinedSpace` lands with its API change, every consumer moves and is checked on main together, and the sync manager is deleted in the same landing. Keeping both paths while consumers move one at a time was the option not taken. Governs B4.

Links: area transport · governs B4 · summary the new JoinedSpace, every consumer's move and the sync manager's deletion land together

### murm_under_p2mere D46 — explicit LAN-only carrier

**Ruled 2026-12-13: "Include Murm in scope and add an explicit LAN-only, no-port-mapping option before running the direct physical tests."** `IrohTransportBuilder::lan_only(ip)` selects one assigned private address and its local prefix. Remove wildcard transports, disable port mapping and relays, refuse additional lookup providers and off-link or mixed address hints. Host bind defaults cannot widen this choice. This constrains the endpoint and Murm's dial inputs, not a system firewall or a grant to read content. Ordinary connections retain their policy.

Links: area transport · summary explicit single-interface LAN binds without port mapping for direct device tests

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
- 2026-12-02 (A3): iroh-blobs 0.103.1 `store/gc.rs` lists stable tags (`:51`) before temp tags (`:58`); its memory store never inserts into `protected`, and its disk store inserts on blob entry writes (`fs/meta.rs:382`, `:443`), not on tag set. 0.105.0 lists temp tags first (`gc.rs:72`, `:79`) and its memory store fills `protected` (`mem.rs:186`, `:486`). `Blobs::delete` is `pub(crate)` and `store::gc` is private in both.
- 2026-12-02 (A3): on 0.105.0 with no guard of ours, `blobs/gc_race.rs` passed 40 of 40 runs (memory and disk, named and unnamed puts), the 1 MiB named fetch 200 of 200 alone, and the transport lib suite 30 of 30. On 0.103.1 every `gc_race` run lost a tagged blob.
- 2026-12-02 (A3): iroh-blobs #291 is open and unfixed in 0.105.0 and on upstream main: one failed collection run ends collection until restart (`store/gc.rs:277`, a `break` after the error log). Murm adds no watchdog.
- 2026-12-02 (A3): iroh's `Endpoint::bind` leaves 43 to 44 copies of the seed on the binding worker's dead stack and one on another worker, measured by `tests/bind_stack.rs` (Windows). See D18's outcome.
- 2026-12-02 (A3): `tests/bind_stack.rs` first planted its control value on a worker stack. Later polls overwrote it under load (one failed run in a workspace test), and the planting zeroed 16 KiB of that worker's dead stack, removing copies the test counts. The control now goes on a blocking thread; D18's outcome carries the numbers from after that change.
- 2026-12-02: p2panda upstream main is `5c49a742` (0.8.2), 25 commits past the fork's base `6d2379a4`; iroh main is 18 commits past `v1.5.0`.
- 2026-12-02 (D26 outcome, the porting lane's runs; "unpatched" is upstream's rewrite without the fork patch): `157b3998` and `3800c259` re-ported (`shutdown_releases_topic_manager_store_immediately` 0/3 unpatched, `shutdown_waits_until_topic_managers_release_the_store` 2/3); `436da84f` covered by the same join; `85f88345` re-ported (`late_manager_syncs_over_an_active_gossip_overlay` 0/3). Dropped: `3bb36461` (`idle_shutdown_returns_promptly` 3/3) and `987f7e2a` (`shutdown_drains_live_sessions_and_forwards_their_final_event` 3/3, replaced by `drain_children_and_wait`); each test was shown able to fail. Kept: `c880761e` (`Builder::protocol_id`; no test in `murm-overlay` or `murm-sync` detects its loss) and `b6899c09` (the `sink` feature, untested).
- 2026-12-02: upstream's sync manager sends `Close` to itself and awaits the reply inside its own supervision handler when a topic manager fails. The actor handles one message at a time, so it hangs. Found by reading, no test covers it; `murm-overlay` drops the topic state directly instead.
- 2026-12-02: the rewritten sync speaks to the old one. `interop.py` with a probe from `da2b93c` against the pre-Murm probe: every pairing converged with 6 operations, and the two different-network pairs stayed apart (the lane's run). Rerun 2026-12-03 from `e061600` against the same pre-Murm probe: the same result. The script's known-peer comparison with the old pair is noise: which side reports `connected` swaps between runs of the old pair against itself, while `reachable` (listener false, dialer true) is the same in every run of all three.
- 2026-12-02 (D20): upstream's `receive_message_without_subscribers` test fails in `murm-overlay` without `ba97a823`'s fix and passes with it.
- 2026-12-02 (D21 assessment): upstream's five sync commits touch 26 files under `p2panda-net/src/sync` and `p2panda-sync` (+1,082, -1,777): `p2panda-sync/src/manager/` is deleted (1,065 lines), `p2panda-net/src/sync/sessions.rs` is new (243), `poller.rs` is deleted, the topic manager is rewritten (496 lines changed). The fork's changes on the same paths since the base are 8 files, +667, -84, of which 429 are tests. No sync message format changes; the protocol constructors do (`TopicHandshakeAcceptor<T>` loses its event parameter, event channels move from broadcast to tokio mpsc).
- 2026-12-02 (D21 assessment): outside `murm-overlay`, `murm-sync` names `p2panda_sync` protocols, `FromSync` and `traits::Protocol` in `joined_space.rs`, `stream_sync.rs` and `synced_space.rs`; the deleted `manager` types and `traits::Manager` are named only inside `murm-overlay` (`sync/actors/manager.rs`, `topic_manager.rs`, `log_sync/builder.rs`, `test_utils.rs`).
- 2026-12-02 (D21 assessment): `p2mere-sync` is named by Murm, gemot (`gemot`, `mien`) and isocosm, the last for one type (`TopicLogSyncEvent`). `p2mere-net` is named by isocosm, knot-editor and graphshell's mere-resident. Consumers require `0.12.1` (caret); Murm requires `>=0.12.2`. No family manifest names the umbrella `p2mere` crate.
- 2026-12-04 (D28): a root `cargo check --workspace` misses nested workspaces; graphshell's every old-API caller sat in `host/`, which its root excludes. Gates for a family-wide move check every nested workspace that reaches the moved crates.
- 2026-12-07 (B1): the lane's setup deadline is not derived. Over the lossy oracle with reliable Reticulum links, catch-up converges at 10% loss and up to 30 ms delay each way (20 of 20 runs), but at 20% and 40 ms the Noise handshake misses `SetupLimits`' 10-second deadline (`Setup(Deadline { stage: Security })`, 3 of 3). Decision 5's facts set only `StreamSyncLimits`. Decision 36 rules that the rate class sets a floor under the setup deadline; with it, the same 20% run converges in 20 of 20.
- 2026-12-07 (B1): Noise over iroh through `SyncLane` can lose its last frames. `serve_noise` returns when the session does and drops the connection, so the dialer's final send fails with `ConnectionLost(ApplicationClosed)` (1 of 5 runs). `serve_native` waits for the dialer to close first, and every iroh lane test uses it. B4 runs `JoinedSpace` over `StreamSync` and should hold the same wait whichever profile it uses on iroh.
- 2026-12-07 (B3): no invitation in the family carries a space and a route together. The one invitation that carries a Reticulum route is mere-cli's `Card` (Graphshell), whose ticket is the owner's TCP server address; the dial then waits for an announce. `JoinedSpace` runs only on the iroh overlay, and `ReticulumTransport` learned peers only from announces.
- 2026-12-07 (B3): retinue had no public way to ask whether a path is known after `request_path`. `Endpoint::has_path` (retinue `c136ed7`) wraps the path table lookup.
- 2026-12-07 (B3): through a Reticulum transport node, a joiner that has never heard the holder announce (interval one hour) gets a path from its path request and converges in under a second over TCP on one machine.
- 2026-12-08: `a_restart_on_the_same_port_keeps_the_address` (`iroh_transport/bind_port_tests.rs`) fails 1 in 30 runs alone, and 3 in 100 after `close()` was made to wait for the accept loop, so that loop's endpoint clone is not the cause (that change was reverted). A probe that retried the rebind every 5 ms found 5 failures in 150 runs, each bound on the second try 90 to 115 ms later; once both loopback families were already free 1.7 ms after the failed bind. iroh releases the UDP sockets after the last `Endpoint` clone drops, and its internal tasks drop them asynchronously, so an in-process rebind of the same port can race that release. Asked whether the test, the builder or neither should allow for it, Mark answered "Test retries": the test now retries the rebind for up to 2 s and still asserts the same id and addresses, and `bind_port_tests` passed 150 of 150 runs.
- 2026-12-08: the ssh-key break recorded on 2026-12-04 was the `mark-ik/ssh-agent-lib` fork naming `ssh-encoding` 0.3 beside `ssh-key` 0.7.0-rc.13 and 0.7.0, which need 0.4. The fork is ported (`2026f6b`, its suite unchanged) and Turnstone's `ports/graphshell` passes `cargo check --features native` on a fresh resolve against it. Graphshell's `host/` and Knot-editor no longer reach the fork; Turnstone's port is its only family consumer.

## Progress

2026-12-02: plan filed; A2 started in worktree murm-iroh-carrier (branch iroh-carrier).

2026-12-02: A2 landed (`8e3b3db`, merging `05f632d`, `d925675`, `8a0e20f`). `IrohTransport` in `crates/transport/src/iroh_transport/`, shared pieces in `iroh_carrier/`. All four A2 done-conditions pass: stream and blob interop with `P2pandaTransport` both ways, the carrier subset of the transport tests ported, a bare carrier dials a ticketed peer, seed residue adds nothing beyond its baseline. Left as overlay-only for A3: the mDNS, gossip, topic and killed-peer tests. Not yet run on the new carrier: the authorized and scoped blob fetch tests.

2026-12-02: A1 assessed; D13 to D17 ruled. A1, A3 and A4 start in worktree murm-overlay-flip (branch overlay-flip).

2026-12-02: on the branch, not yet on main: `murm-overlay` (`c42d41a`), the flip and the deletion of `P2pandaTransport` (`19efb5f`), dial-back and the fallible signer (`4d35bcc`), the bind-stack settings (`165dfd1`), iroh-blobs 0.105 (`8d8830e`). D18's outcome recorded; D19 re-ruled; D20 to D23 ruled. Still to do before it lands: D20's gossip port, D21's sync rewrite, D23's setting and test, then the full verification again.

2026-12-02: on the branch: D20's gossip port (`daa55a4`), D23's setting and test (`f2cdf42`). D24 to D26 ruled. Still to do before it lands: the fork's 0.8.2 intake as p2mere 0.13.0 (D20's three small fixes, D21, D24, D25), the rewrite ported into `murm-overlay` (D21, D26), then the full verification again.

2026-12-02: the fork intake is on p2mere branch `intake-0.8.2` (not pushed, not published); the rewrite port into `murm-overlay` is under way, uncommitted. D27 and D28 ruled. The landing now waits for: the port and `murm-sync`, eidetic branch `p2mere-0.13`, and worktrees of distillery, gemot, graphshell, isocosm, knot-editor, mere, retinue and turnstone compiling against all three.

2026-12-02: the port is on the branch (`f6628cb`, `ed0a5c5`, `da2b93c`), verified by the full workspace suites. D30, D31 and D32 ruled and on the branch (`e9d1ba0`, `1811ca0`, `ba9aef6`), with the READMEs updated. The fork's `intake-0.8.2`, eidetic's `p2mere-0.13` and `overlay-flip` are pushed as branches; nothing is published. Still to do before it lands: the eight consumer worktrees (D28), a merge of eidetic's moved main into `p2mere-0.13`, and the publish go-ahead.

2026-12-04: D33 ruled. D28's patch table: each consumer worktree's `.cargo/config.toml` (skip-worktree, or untracked in graphshell) points crates.io's `p2mere-*` and every family git source at the prepared worktrees and moves build output to `C:	\cargo-targets\<repo>-p2mere013`, so hooks pass on local commits before anything is published. Committed locally, not pushed, each passing `cargo check --workspace --all-targets` against the table: mere `f5d9aeac6`, retinue `67a0ed83366`, distillery `4c4b324`, gemot `169ce72` (gemot's 3 failing tests, two Reticulum TCP and one I2P, fail the same way on unpatched main `934e6dd`). Eidetic's main is merged into `p2mere-0.13` (`d4aa87c`). Still to do: graphshell, knot-editor, isocosm, turnstone and inker; then the publish and the landing.

2026-12-04: D34 ruled. All nine consumers are committed locally on `p2mere-0.13`, not pushed: mere `f5d9aeac6`, retinue `67a0ed83366`, distillery `4c4b324`, gemot `169ce72`, graphshell `dfd65ceb` and `9f9b8b61`, inker `a4c9c8e`, knot-editor `aebd025`, isocosm `ad600aa0`, turnstone `dd2a59d2`. Each passes `cargo check --all-targets` against the patch table in its root workspace and in every nested workspace that reaches Murm, Eidetic or the fork (the root check alone missed graphshell's `host/`), plus the feature sets the changed code sits behind. Test failures seen on the branches fail the same way on unpatched main. Knot's relation intake test follows graphshell's `replay_as`, a fresh-resolve break on Knot main as well. Still to do: the publish and the landing.

2026-12-04: landed. p2mere 0.13.0 published to crates.io and tagged `v0.13.0` (`a37cdce7`, which merges p2mere main's `2f106873`: its spaces half is taken, its umbrella half leaves with the umbrella; UPSTREAM.md records both). Pushed to main after merging each repo's newer main: Eidetic `4ef9ff6`, Murm `6e3069f`, mere `f5d9aeac6`, retinue `64744c140a4`, distillery `8282f38`, gemot `169ce72`, inker `a4c9c8e`, graphshell `8f23fd3c`, knot-editor `fec8d94`, isocosm `ad600aa0`, turnstone `eb847df5`. Two of those merges conflicted with tests main had rewritten (graphshell's carrier tests, Knot's sync host); main's version was taken and the port reapplied. With the patch tables gone, every landed root and nested workspace passes `cargo check --all-targets` on a fresh resolve, with two breaks that predate this plan and are not its to fix: ssh-key 0.7.0-rc.13 breaks the `mark-ik/ssh-agent-lib` fork (graphshell's `host/`, knot-editor and turnstone pass with ssh-key held at rc.12 in the untracked lock), and retinue's whole-workspace check unifies two `embassy-time-driver` tick rates (its gate package set passes).

2026-12-04: CarrierKind renamed through: notochord's `CarrierKind::P2panda` is `Iroh` in Dramatis `f44e126`, Murm `b91f6cd`, graphshell `232d64a7` and Turnstone `c3e5e9e6`, with no alias. D35 ruled and carried out in graphshell `536c47ce`. The upstream ledger in mere gained items 17 to 24 from this plan's findings (`831d75361`, `71d308b82`). A fresh resolve now meets wgpu 31.0.0: wgpu-cue's `>=30.0.2` bound takes it while Cambium stays on 30, so graphshell's `host/` fails house convergence unless wgpu is held at 30.0.2 in the untracked lock. That is outside this plan.

2026-12-07: B1 landed. `IngressContext` carries `reliable`, `frame_ceiling`, `rate` (`RateClass`) and `metered`, each absent unless the carrier knows it; `OutboundSession` carries the same context (`TransportKind::Unreported` for the default adapter). iroh, memory, Noise over TCP and in-process streams report reliable; I2P reliable and constrained; Reticulum reliable on its reliable-link lane, narrowband once a packet interface is attached, and unreliable for best-effort links over one. `StreamSyncLimits::for_carrier` derives the bounds, `SyncLane::with_overrides` replaces any of them, and `StreamSession::run` now takes the lane's bounds. Both done-conditions pass in `murm-sync`'s `carrier_facts` test (feature `reticulum`): one catch-up over iroh (native profile), Reticulum on TCP and the lossy oracle at 10% loss, 20 of 20 runs, with no limits passed by hand; a best-effort link over a packet bearer is refused at both ends with `StreamSyncError::Unreliable`. The workspace suites pass with all features. `transport`'s `a_restart_on_the_same_port_keeps_the_address` fails about one run in three when the rebind finds the port still held; it predates B1. Knot-editor's link-carrier fixture gains the context field.

2026-12-07: D36 ruled and carried out. The lane's setup deadline follows the rate class (constrained 60 s, narrowband 300 s) with `StreamSyncOverrides::setup_timeout` as the owner's override, and `Transport::carrier_context()` lets a dial size setup, and refuse an unreliable carrier, before it opens a stream. The lossy leg of `carrier_facts` now runs at 20% loss and up to 40 ms delay each way: 20 of 20 runs, about 13 seconds each.

2026-12-07: B2 landed, with D37. `StreamSync::live()` returns the session and a `LiveSender`, which pushes local operations, waits for live mode (`started()`) and closes the session; remote operations reach `accept` as catch-up ones do, and `StreamSyncOutcome::live` says whether the session went live. The protocol's own live mode (`TopicLogSync`'s live channel, which `StreamSync` had passed as `None`) carries them, so the wire is unchanged. The catch-up deadline lifts once live and the codec's read budget renews per deadline-length window. The done-condition passes in `murm-sync`'s `live_sync` test (features `reticulum` and `i2p`): once both peers are live, each writes an operation and pushes it through its session, and both converge, with no gossip, over Reticulum on TCP, I2P through the scripted SAM fixture and iroh on its native profile, 15 of 15 runs. `stream_sync` adds a session that outlives its catch-up deadline, and the codec's tests cover the window under a paused clock.

2026-12-07: B3 landed, with D38 to D41. `SyncLane::serve_space` and `dial_space` run the space sync protocol (`murm/sync/v1`): the dialer names the space inside Noise, and the holder's `select` rule sees the authenticated peer and the space id together. `transport::RnsRoute` is the 64-byte route, `ReticulumTransport::route` names a host's own and `add_route` learns a peer's; a dial on a peer known by route or announce sends a path request and waits for the path within the connect timeout. `ReticulumTransportBuilder::announce_alpns` announces a name without serving it, which `public_space_alpn` uses for public spaces. Resolve's `Hint` gains `rns:`, and its Reticulum adapter dials the peer an `rns:` hint names. The done-condition passes in `murm-sync`'s `space_join` test (feature `reticulum`): a holder and a joiner reach one Reticulum transport node over TCP, the joiner gets the space id and an invitation (the holder's Noise key and `rns:` route) and no address, has not heard the holder announce, and joins, catches up and converges on an operation written once live; the same file covers a refused space and a public space found by its announce. 8 of 8 runs.

2026-12-07: B4, Murm's half. `murm_sync::space` holds the space host and joined lanes. `SpaceHost::native` (iroh TLS) and `SpaceHost::noise` (any carrier) accept `murm/sync/v1` once per carrier and dispatch on BLAKE3(lane id), read inside the secured session as one application frame (four-byte length, then 32 bytes; a native stream's setup meters application frames, so B3's bare 32 bytes became this frame on every carrier). `JoinedSpace::join(host, peers, lane, store, topic, accept)` takes a `PeerSource` (D42): `GossipPeers` on the iroh overlay, `PeerList` for invitation routes, `AnnouncedPeers` for public spaces on Reticulum; peers that dial in are synced too. One live `StreamSync` per authenticated peer; a mutual dial keeps the session the smaller peer id dialed; failed dials retry every 5 s while the source lists the peer. Accepted operations relay to the other live sessions (D44). p2mere-store's futures are not `Send`, so each lane drives its sessions on one thread of its own (a `LocalSet` on the runtime's handle), as the overlay's thread-local actor did. `IrohOverlay::space_parts()` replaces `sync_parts()`; `gossip()` serves catalogue advertisements. `SyncedSpace`, the overlay's `sync` module (LogSync, its manager and hooks), its chat example and e2e test are deleted, with the two line-ceiling exceptions; `SyncHooks` moved to `murm_sync::space`. Verified by `murm-sync`'s `space_converge` (feature `reticulum` and `i2p`): three peers in a line through one hub converge on prior history and on an operation relayed through the middle peer, over iroh (native), Reticulum and I2P (Noise), changing only the carrier; gossip neighbours converge through the overlay's host; a mutual dial keeps one session. 8 of 8 runs with `space_join`.

2026-12-07: B4 landed across the family (D45). Every `JoinedSpace` caller takes `(&SpaceHost, &impl PeerSource)` from `space_parts()`: Gemot `44f0e48` (its moot lanes, relay store and Commons `StreamSync` on B2's API), Distillery `32edaff` (the synced mesh and the durable inference journal), Graphshell `e1c3aece4` (the resident's carriage, domain graph and inference journal), Knot-editor `174699e`, Isocosm `6e3022f2` (campaign sync rewritten as a joined space on `isocosm/campaign/v1`, dropping `murm-overlay` and `p2panda-sync`), Turnstone `6782880a` (place lanes and the Reticulum graph worker on `with_overrides`) and Cleromancy `ab6682a`. Murm `0c78763` documents that the overlay must outlive the spaces its gossip peers feed: Distillery's blob delivery test dropped it and formed no sessions. Two fixture findings: Reticulum fixtures that bind their own transports use `NetworkStampPolicy::rns_1_6_0()`, since 1.6.1 destination stamps mine with no budget and timed out Gemot's Commons tests; and `announced_on` lets a dial skip the path wait for a peer already heard (Murm `9f68f76`). Each consumer was checked and tested on main with its own hooks.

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

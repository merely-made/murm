# mere-transport

The peer transport layer for the [mere](https://crates.io/crates/mere) browser.
Package name is `mere-transport`; the lib is `transport`, so consumers write
`use transport::...`.

It wraps [iroh](https://www.iroh.computer) for authenticated, encrypted QUIC
streams between known peers, exposes content-addressed blob storage (BLAKE3 via
`iroh-blobs`), and presents a `Transport` trait the rest of the workspace takes
as a generic parameter rather than a `Box<dyn Transport>`.

Consumers layer their own framing on the byte stream. Each protocol registers
its own ALPN string (`murm/sync/v1`, `mere/coop/v1`, and so on) so several
protocols share one peer connection.

## Public surface

`blobs`, `memory`, `iroh_transport`, and the feature modules are
public. `transport`, `accepted`, `peer_id`, `alpn`, and `error` are private and
their contents are re-exported at the crate root, so a caller writes
`transport::PeerID`.

| Source | Contents |
| --- | --- |
| `transport` | The `Transport` trait; `learn_address` hands a carrier an address a peer published for it (iroh and I2P read their tickets, the memory fixture `memory:<hex>`, the rest take none) |
| `accepted` | `AcceptedSession<S>`, `IngressContext`, `IngressInterfaceId`, `TransportKind`, `RateClass` |
| `OutboundSession<S>` | Outbound stream with honest initiator authentication, shared-link facts and the same `IngressContext` an accepted session carries |
| `iroh_transport` (feature `iroh`) | `IrohTransport`, `IrohTransportBuilder`, `AddressSigner`, `ConnectionOutcome`, `NetworkId`, `network::salted_alpn`; root re-exports `IrohStream`, `BindIps`, `parse_ticket` and `RelayUrl` |
| `memory` | `MemoryTransport::pair(a, b)` and `MemoryTransport::mesh(nodes)`, the in-process test fixture |
| `directory` (feature) | `route` / `route_of` (an author key to its device), `dial`, `admit` / `admit_of` (an accepted session's carrier key to its device), `ListedDevice`, `PublishedAddress`, `Refused`, over insigne's `Directory` of verified persona and device documents (`dramatis/design_docs/2026-12-04_persona_document_plan.md`, D44 to D46) |
| `peer_id` | `PeerID` (newtype over `Ed25519PublicKey`; `from_public_key`, `public_key`, `to_bytes`, `from_bytes`) |
| `alpn` | `Alpn`, a hash-friendly protocol-name newtype |
| `blobs` | `BlobStore`, `BlobHash`, `BlobError` |
| `error` | `TransportError` |
| `noise` (feature) | `NoiseStream`, `handshake`, `secure_initiator`, `secure_responder`, their `*_with_facts` variants, `NoiseHandshakeFacts`, `NoiseSessionFacts`, `ProofError`, `NOISE_PARAMS`, `NOISE_PROFILE`, `NOISE_PROFILE_VERSION`; `NoiseListener` under `mux` |
| `mux` (feature) | One connection per peer on the stream carriers: Noise once, then yamux. `MuxStream` (with its connection's `handshake()` facts), `MUX_PROTOCOL`, `IDLE_TIMEOUT`, `MAX_PENDING_CONNECTIONS`. `NoiseListener` and `I2pTransport` run on it |
| `notochord` (feature) | `AcceptedSession::session_facts` / `into_session`, `initiator_binding`, `initiator_link_binding` |
| `reticulum_transport` (feature) | `ReticulumTransport`, `ReticulumTransportBuilder`, `ReticulumInterface`, `ReticulumStream` |
| `rns_route` | `RnsRoute` (a peer's 64-byte Reticulum identity as `rns:<hex>`), `RnsRouteError`, `RNS_ROUTE_SCHEME` |

Root also re-exports
`Ed25519PublicKey` and `IdentityProvider` from identity, and the `VERSION` /
`STAGE` consts.

`ReticulumTransport` learns peers two ways. Verified announces on the names it
serves or watches (`watch_alpns`, `announced_peers`), and routes:
`route()` gives a host's own `RnsRoute` for an invitation, and `add_route`
learns a peer's. A dial on a known peer asks the network for a path
(`request_path`) and waits for one within the connect timeout, so the dialer
need not have heard the peer announce. `announce_alpns` announces names the
transport does not serve, such as a public space's.

## The `Transport` trait

```rust,ignore
pub trait Transport: Send + Sync {
    type Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static;
    fn local_peer_id(&self) -> PeerID;
    fn connect(&self, peer: PeerID, alpn: Alpn)
        -> impl Future<Output = Result<Self::Stream, TransportError>> + Send;
    fn accept(&self, alpn: Alpn)
        -> impl Future<Output = Result<AcceptedSession<Self::Stream>, TransportError>> + Send;
}
```

`accept` returns an `AcceptedSession`, not a bare stream: the stream plus the
protocol, the ingress context, and `peer: Option<PeerID>`. `peer` is `Some`
only where the carrier itself authenticated it (p2panda, and `MemoryTransport`
by construction); Reticulum reports `None`. A subject named by application
bytes is never placed there. `is_transport_authenticated()` reads that
distinction; `into_stream()` discards the context.

`connect_session` retains outbound binding facts alongside its stream. The
default for an unknown adapter reports no authenticated initiator or shared
link. P2panda and the paired memory fixture report the local identity they
prove to the responder; Reticulum reports no initiator identity and its actual
shared link. `OutboundSession::proof_binding()` (`notochord` feature) produces
the same common carrier context as the responder's acceptance. A local routing
key alone is never evidence that the far end authenticated it.

`IngressContext` also carries four optional carrier facts: `reliable`,
`frame_ceiling`, `rate` (`RateClass`: narrowband, constrained, broadband) and
`metered`. A carrier fills what it knows and leaves the rest absent. iroh,
memory, Noise over TCP and in-process streams report reliable; I2P reports
reliable and constrained; Reticulum reports reliable on its reliable-link lane
and, once a packet interface is attached, narrowband, and unreliable for
best-effort links. Best-effort Reticulum over TCP alone reports nothing, since
a path past the first hop may cross a bearer this end cannot see. The default
`connect_session` reports `TransportKind::Unreported` with no facts. `Transport::carrier_context()` gives what a carrier knows before it opens a
stream (the same facts, without link or interface); the default reports
nothing. With the
`reticulum` feature the crate re-exports `retinue`, for drivers of
`attach_packet_interface`.

Noise speaks libp2p's Noise spec (`libp2p/specs`, `noise/README.md`):
`Noise_XX_25519_ChaChaPoly_SHA256`, 2-byte big-endian length framing, and a
`NoiseHandshakePayload` in handshake messages two and three carrying the
sender's Ed25519 key and its signature over `noise-libp2p-static-key:` and the
Noise static key, made fresh for each session. rust-libp2p's libp2p-noise
completes the handshake with it in both roles
(`testing/transport-conformance/tests/noise_libp2p.rs`). After the handshake
the initiator declares its protocol inside the session, Murm's own frame: no
multistream-select runs. The `*_with_facts` APIs also expose the
verified role-ordered Ed25519 participants, exact profile/version
(`mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519`, 2) and the fresh
32-byte handshake hash. The secure variants also retain the authenticated inner
protocol. With both `noise` and `notochord`,
`NoiseSessionFacts::secure_channel_facts()` supplies the shared admission
vocabulary; the original carrier facts stay separate and unchanged. Noise
alone does not enable the Notochord dependency. Expected-peer checks and
admission remain the service owner's responsibility.

## Bounded service security

The `security` module (`noise` feature) adds exact owner-selected profiles:
`ServiceSecurityPolicy::noise`, `native`, or explicit `public_plaintext`.
There is no opportunistic negotiation or fallback. Noise requires libp2p's
Noise profile above, checks the expected peer when configured, and verifies the
independent inner protocol. Plaintext produces no secure-channel facts or
authenticated peer. Services disclosing bearer invitations or privileged
object references require a confidential profile.

Store one `SetupGate` with the service and call `reserve` before connecting.
`SetupGuard::run` applies the same absolute deadline to connection establishment
and subsequent admission. Its `noise_initiator` / `noise_responder` return a
`PreparedStream`, security facts and the same guard. Keep that guard through
Notochord admission; only `admitted()` lifts setup I/O budgets and returns the
pending permit. `refused()` records admission refusal. Drop/cancellation
returns the permit and poisons both raw I/O and buffered decrypted bytes.
Cancelling a polled `guard.run(...)` also poisons partial framing and returns
capacity immediately, even if the guard and stream remain retained. A retained
guard cannot admit or restart that cancelled session. Timeouts and I/O-budget
refusals likewise release the shared permit at their terminal transition.
Convenience methods on `SetupGate` serve already-established streams; their
deadline begins at that call and therefore does not cover an earlier connect.
Application lifetime, payload, subscriber and slow-consumer limits begin after
admission and remain the application owner's responsibility.

`SetupGuard::native` takes a stream that carries its own evidence
(`NativeSecured`, sealed: only this crate's `IrohStream` and `MuxStream`
implement it, and `NativeChannelFacts` has no public constructor). It reads no
byte and runs no handshake. An `IrohStream`'s evidence comes from that exact
backend stream. Its TLS exporter context binds the bidirectional stream ID, both
role-ordered backend identities, profile/version, the registered service name
and the carrier's actual network-salted TLS ALPN. The returned public binding is a
digest, not raw exporter keying material. A different stream on the same QUIC
connection has a different binding. This mode authenticates the carrier's
identity; an independent application identity requires an appropriate admission
proof or the selected inner Noise profile.

A `MuxStream`'s evidence comes from its connection's verified Noise handshake
(layer_map, phase Once): profile `MUX_STREAM_PROFILE`, its initiator the end
that opened the stream, and its binding SHA-256 over the profile and version,
the connection's handshake hash, the yamux stream id and the stream's protocol.
Another stream on the same connection has another binding. yamux would let an
opener reuse the id of a stream both ends have closed; the accepting side of a
connection refuses a stream under any id the peer has opened before, so no two
streams of one connection share a binding.

Iroh already encrypts through relays. Reticulum links also encrypt their link
payload; their absent carrier-proven initiator is an authentication distinction,
not a plaintext label. The native evidence adapters cover iroh and the mux
(I2P, `NoiseListener`). A Reticulum-native admission profile needs its own
verified link evidence and qualification; it must not invent an authenticated
initiator. Noise remains optional under each service's declared requirements.

Defaults are a 10-second total deadline, 16 KiB read/write each, a 4 KiB encoded
frame, 24 frames and 512 I/O polls through security plus admission. Limits are
explicit and configurable up to 300 seconds, 1 MiB each direction, 65,535 bytes
per frame, 4,096 frames and 16,384 polls. The shared pending gate clamps to
`MAX_PENDING_SETUPS` (256), including absurd caller values without a semaphore
panic; zero disables admission. Frame prefixes are checked before body
allocation, and setup byte/poll counters are cumulative. Encoded buffer storage
scales with pending setups and bounded frames. Incoming setup scratch follows
the configured frame cap; the shared Noise writer can still allocate one
65,535-byte output frame before its setup adapter refuses an oversized write.
At the hard ceilings this cost is multiplied by at most 256 pending setups;
crypto state and caller-owned
admission allocations remain additional costs. These are software bounds, not
a measured whole-process heap or embedded-memory receipt.

`SetupStats` reports establishment, secure-policy success, application admission,
stage-specific refusal, timeout, cancellation and capacity counts. Public
plaintext does not increment the secured count. Diagnostics contain no bearer
capabilities, plaintext buffers or protocol/identity dumps.

## Key entry points

| Item | Role |
| --- | --- |
| `IrohTransport::builder_for(&DerivedKeypair)` | Production builder over a scoped Personae-derived key. `builder(&Ed25519Keypair)` requires `test-identity` outside this crate's tests; `builder_from_seed_ref(&[u8; 32])` accepts borrowed external seed material. |
| `IrohTransportBuilder` | `alpns`, `blobs`, `scoped_blobs`, `relay_url`, `bind_ips`, `bind_port`, `network_id`, `hooks`, `address_lookup`, then `bind()`. |
| `endpoint_addr`, `ticket`, `add_peer`, `add_peer_ticket`, `peer_ticket`, `peer_paths` | Explicit bootstrap: serialize this node's `EndpointAddr` to a pasteable ticket and dial back from one. |
| `endpoint`, `address_signer`, `connect_addr`, `accept_protocol_exact`, `stop_protocol_exact`, `outcomes` | What an overlay mounted on the carrier asks of it. Gossip, discovery, topics and `KnownPeer` live in `murm-sync`'s `IrohOverlay`. |
| `BlobStore::new()` / `BlobStore::open(root)` | In-memory (`iroh_blobs` `MemStore`) or on-disk (`FsStore`) behind the same API; `is_persistent()` reports which. |
| `put_bytes`, `get_bytes`, `read_range`, `has`, `flush`, `shutdown` | Local blob operations. `fetch_from` downloads a blob from a peer over an `IrohTransport`. |

`PeerID` is named for peer identity to keep it distinct from `kernel`'s graph
`NodeId`.

## Features

| Feature | Effect |
| --- | --- |
| `iroh` (on) | `IrohTransport`, blobs, tickets and peer routes. Off, the crate builds with no iroh in its tree. |
| `reticulum` (off) | Builds `ReticulumTransport` over `retinue`, Mark's Rust Reticulum stack, for the bilateral stream lane on LoRa / packet-radio / serial links. Sync and blob transfer stay iroh-only. Adds `retinue`, `hkdf`, `sha2`. |
| `noise` (off) | An application-layer Noise_XX handshake that composes inside a stream a carrier already opened, and stands alone over TCP where there is no carrier. Adds `snow`, `hkdf`, `sha2`. |
| `notochord` (off) | Converts an `AcceptedSession` into `notochord::SessionFacts`, plus the initiator-side proof bindings. |

The `notochord` integration test declares `required-features = ["notochord"]`,
so a bare `cargo test -p mere-transport` skips it.

## Dependencies

| Crate | Why |
| --- | --- |
| `identity` (`personae`) | Scoped `DerivedKeypair` for production transport construction; `Ed25519PublicKey` behind `PeerID`. External providers can lend raw seed material. |
| `iroh` (feature `iroh`) | QUIC, under the default-on feature. |
| `iroh-blobs`, `iroh-tickets` | Content-addressed storage; pasteable `EndpointAddr` tickets. |
| `tokio` | Stream I/O, the accept plumbing, `endpoint_addr`'s discovery wait. |
| `retinue`, `snow`, `hkdf`, `sha2`, `notochord` | Optional, per the features above. |
| `yamux`, `tokio-util` (feature `mux`) | The stream multiplexer, standalone; `compat` bridges its `futures` I/O to tokio's. |
| `insigne` (feature `directory`) | The directory of verified persona and device documents. |

## Consumers

- `murm-sync` carries a space's signed p2panda-core operations over transport
  streams, catch-up and live, through `StreamSync`.
- `gemot` uses transport streams and gossip topics for moot-scoped event sync.
- `mesh` rides the carrier and `murm-sync`'s overlay for its sync lane.
- `commons-spine` depends on it with `reticulum` enabled.
- Fetch's `iroh-blobs` feature fetches artifacts through `BlobStore` / `BlobHash`
  over an `IrohTransport`.

## Status

Pre-1.0 (`STAGE = "pre-alpha"`). The `Transport` trait, `MemoryTransport`,
`IrohTransport` (gossip and LogSync mount on it from `murm-sync`), and
both memory- and disk-backed `BlobStore` are in place. The `reticulum`,
`noise`, and `notochord` lanes are present behind their features, default-off.
Production discovery wiring continues to land.

Protocol semantics (a space's log, folds, tiers) live above this crate.

## License

MPL-2.0 (see LICENSE).

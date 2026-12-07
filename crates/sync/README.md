# murm-sync

Shared network sessions over injected overlay endpoints. `JoinedSpace` owns
one LogSync session, its live stream and the receive drain in shutdown order.
`SyncedSpace` reports actual received operations and reconciliation rounds.
`MunimentAddressBook` stores transport addresses over a caller's backend.

The host binds an `IrohTransport` and mounts `overlay::IrohOverlay` on it
(address book, mDNS, discovery, gossip from `murm-overlay`); `sync_parts()`
supplies the endpoint and gossip handles. Dropping the overlay leaves the
carrier up.
The domain supplies an operation store and an admission callback. Stickleback
in Eidetic retains validated history, causal processing, retention and group
encryption. `GroupKeySync` connects its receiver capability to this network
session without passing the lane's signing material to the receive task.

Moved from Eidetic's Stickleback networking feature at
`1014cf48e1882ff926b55f3509ac3dbf5a5aec8e`, preserving protocol ids and storage
formats. The canonical scope and qualification live in Murm's transport
consolidation plan, T7.

## Catch-up over any stream

`StreamSync` runs p2mere-sync's `TopicLogSync` (catch-up, and live mode
through `StreamSync::live`) over any
`AsyncRead + AsyncWrite`, for carriers other than the iroh overlay: it frames
with its own bounds (frame ceiling, read budget, one deadline) and hands each
received operation to the caller's `accept` in order, waiting while `accept` is
busy rather than dropping operations, usually `processor_accept` over a
stickleback `OperationProcessor`. The caller secures and admits the stream
first; `murm_sync::sync_lane::SyncLane` (feature `sync-lane`)
does that through the shared setup gate for native iroh security, Noise over a
carrier's stream and Noise over TCP.

The lane also picks the bounds. Each session's carrier facts (reliable, frame
ceiling, rate class, metered, on `IngressContext`) give `StreamSyncLimits`
through `StreamSyncLimits::for_carrier`: unknown and broadband keep the
defaults, constrained (I2P) and narrowband (packet radio) get smaller frames
and budgets and longer deadlines, and a metered carrier quarters the budget.
`SyncLane::with_overrides` takes the owner's `StreamSyncOverrides`, which
replace any derived value. A carrier that says its stream may drop or reorder
bytes is refused with `StreamSyncError::Unreliable`; overrides never lift
that. The setup deadline follows the same facts: the lane raises its
`SetupLimits` timeout to the rate class's floor (constrained 60 s,
narrowband 300 s), and `StreamSyncOverrides::setup_timeout` replaces it. A
dial sizes setup from `Transport::carrier_context()`, before any stream
exists, and refuses an unreliable carrier without dialing. Sessions receive their bounds from the lane, so `StreamSession::run`
takes them as an argument.

A live session (`StreamSync::live()`) stays open after catch-up: its
`LiveSender` pushes local operations, waits for live mode with `started()` and
closes the session, and the remote's new operations reach `accept`. Both ends
must agree to go live, as they agree on the topic. Catch-up keeps its deadline
and read budget; once live there is no deadline and the budget renews every
deadline-length window (decision 37).

Space sync (decision 38) serves every space a host holds on one protocol,
`murm/sync/v1` (`space_sync_alpn`). `SyncLane::dial_space` names the space
inside Noise, as the first 32 bytes after the holder has proved the key the
invitation names; `serve_space` hands the authenticated peer and the space id
to the owner's `select` rule, which returns the session to run or refuses. A
refusal and a space the holder does not serve look the same to the dialer. On
Reticulum that is one announce per node, naming no space. A public space
(decision 41) is also announced as `public_space_alpn(id)`, a name holders
announce and do not serve; a joiner watches it and dials the space sync
protocol of whoever announced it.

## Catalogue advertisement carrier

`advertisements::Advertisements` joins caller-selected gossip over the existing
endpoint. The caller supplies message and pending-queue limits; overflow is
counted and the oldest pending hint is dropped. Drop stops the receive task.
Payloads remain opaque: Gemot verifies catalogue identity, signatures, expiry,
sequence watermarks and current authority. Subject classes never determine
discovery topics. Public metadata advertising must be explicit; confidential
rendezvous requires an unpredictable topic and its own audience protection.

Qualified by the real two-endpoint gossip/budget test; this is a local transport
gate, separate from app UI or remote-machine acceptance.

Repeated hints use a fresh 16-byte delivery nonce inside a versioned bounded
carrier frame, so gossip deduplication does not suppress reannouncement after
late history or a new peer. The application signature, sequence and deadline
remain unchanged and authoritative. The real gossip test covers a second
delivery of identical application bytes.

# murm-overlay

p2panda's overlay running on an iroh endpoint Murm binds: address book, mDNS,
confidential topic discovery and gossip.

These are p2panda-net's networking modules, moved into Murm with their file
layout and licence (MIT OR Apache-2.0, unlike the rest of the workspace). The
p2mere fork stopped carrying `p2panda-net` at 0.13.0. Upstream binds its own
endpoint. Here the host binds it, implements the small `Carrier` trait, and
mounts the overlay with `CarrierHandle`. Protocol ids are salted with the
network id exactly as upstream does, so peers running upstream p2panda-net on
the same network id still interoperate.

`murm-sync`'s `IrohCarrier` implements `Carrier` over `mere-transport`'s
`IrohTransport`, and `murm_sync::overlay::IrohOverlay` mounts the services a
host asks for. Each overlay withdraws only the protocols it registered, so a
late drop leaves a newer overlay on the same carrier alone.

Upstream's log sync manager was removed (murm_under_p2mere B4, decision 45).
`murm-sync`'s `JoinedSpace` runs the same `TopicLogSync` protocol on any
carrier, and takes this overlay's gossip neighbours as one source of peers;
the [Murm under p2mere](../../design_docs/2026-12-01_murm_under_p2mere_plan.md)
plan records why.

## Features

- `supervisor`: supervision of the overlay's actors. Off by default.
- `test_utils`: a test carrier, SQLite test stores and fixtures for this
  crate's tests. Never on in a host build.

# Murm design docs

The sole canonical index for `design_docs/` (core §6 of
[DOC_POLICY.md](DOC_POLICY.md)). Started 2026-12-02.

## Working principles for AI assistants

- Read this file first, then `DOC_POLICY.md`, before starting work.
- Verify what a doc says against the code before relying on it: paths, line
  counts, signatures, dependency edges.
- Work that changes code gets a dated plan with done-conditions, never time
  estimates (policy §8).
- A durable working principle learned in a session is added to this section in
  the same session (policy §10).
- To check a repository that takes Murm by git against an unpushed Murm tree,
  patch every package it takes from `merely-made/murm.git` to the local path
  with `--config patch...` on the command line, never in a committed file, and
  confirm with `cargo metadata --all-features` that no Murm package still comes
  from git. Run the untouched baseline the same way first.
- Where there is no IPv6, `IrohTransport` binds IPv4 alone
  (`BindIps::v6_available`), and so must any test that builds an iroh endpoint
  of its own. Two tests still cannot show their point on such a host: murm-sync's
  `both_sides_dialling_at_once_stays_connected_while_the_link_delivers` (its
  control never comes) and, in some runs, mere-transport's `seed_residue`
  (layer map plan, Findings). Compare against the baseline before blaming a
  change.
- `testing/transport-conformance` is a workspace of its own, where reference
  implementations Murm must not depend on (libp2p-noise) live as
  dev-dependencies. It has no `deny.toml`: run `cargo deny --all-features
  --manifest-path testing/transport-conformance/Cargo.toml check licenses bans`
  from the repository root so Murm's applies.
- Test sweeps across many feature sets fill the disk through `incremental`
  caches. Run them with `CARGO_INCREMENTAL=0`; an existing
  `target/build/debug/incremental` is a cache and can be deleted.
- Before widening a public parameter from a concrete carrier (`&IrohTransport`)
  to a generic one (`&C`), search the repositories that take Murm for callers
  that pass an `&Arc<..>`: deref coercion reaches a concrete type and not a
  generic parameter, so those callers stop building (layer map plan, Findings,
  step 7).
- A test that checks a stream is refused waits less than the setup deadline
  (10 s by default). A host that took the stream and waited out its setup
  also closes it with no byte, so a longer wait cannot tell the two apart
  (layer map plan, Findings, step 9).
- Before deleting or renaming a Murm package, search every repository that
  takes Murm by git for a `[patch]` entry naming it, under any source URL.
  Cargo refuses a patch whose source holds no package of that name, so a
  stale entry stops that repository resolving once Murm's `main` moves.

## Active docs

- [2026-12-30_i2p_holder_plan.md](2026-12-30_i2p_holder_plan.md): move `murm-i2p` to Emissary upstream git (`0928cf3`) without C TLS dependencies, settle the `emissary-core` debug-assertion override on live I2P, add per-carrier signing on `HolderService`, and qualify `anonymous_i2p_key` across a live router restart.
- [2026-12-01_murm_under_p2mere_plan.md](2026-12-01_murm_under_p2mere_plan.md)
  — audit and plan for Murm owning the iroh endpoint, with p2mere-net moving
  from endpoint authority to a tenant, then one session layer over every
  carrier. Twelve decisions, phases A1 to A4 and B1 to B4.
- [2026-12-09_layer_map_plan.md](2026-12-09_layer_map_plan.md): the stack's
  jobs and who does each, with Murm as the glue; one live-push path per link,
  identity across layers, relays compared; phases Noise, Mux, Once, Legs,
  Relay crate, Relay, LXMF, Cable, BLE, Radio keys and Reading key, and a
  work order for an agent building them. Eight decisions (D1 to D8), one open
  question (8, Noise over TCP as a carrier). Supersedes the carriers-under-iroh
  plan (archived 2026-12-09), whose D3 it carries.

## Plans still in Retinue

These also govern Murm code and remain in Retinue's `design_docs/`; they are
cited by path.

- `retinue/design_docs/2026-10-28_transport_consolidation_plan.md`
- `retinue/design_docs/2026-10-29_secure_sessions_and_live_interaction_plan.md`
- `retinue/design_docs/2026-11-25_repository_layers_plan.md`

## Policy and description

- [DOC_POLICY.md](DOC_POLICY.md) — documentation policy: canonical core, with
  Murm's local addendum.
- `PROJECT_DESCRIPTION.md` — maintainer-reserved (policy §7); not yet written.

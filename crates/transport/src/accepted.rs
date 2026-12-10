// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Honest acceptance context for inbound sessions.
//!
//! V4 of the 2026-07-24 low-power radio and managed-network plan
//! (`mere/design_docs/mere_docs/implementation_strategy/2026-07-24_low_power_managed_network_plan.md` (`mere/design_docs/mere_docs/implementation_strategy/2026-07-24_low_power_managed_network_plan.md`)).
//!
//! [`crate::Transport::accept`] used to return a naked stream, which left a
//! policy layer above with nothing to decide on: it could not tell which
//! protocol a session claimed, whether the transport had actually
//! authenticated the peer, or which bearer the session arrived over.
//!
//! ## D4: transport facts are facts, not claims
//!
//! The plan's load-bearing rule. [`AcceptedSession::peer`] is `Some` **only**
//! when the transport itself authenticated the peer:
//!
//! - iroh authenticates its connections, so it reports the peer.
//! - [`crate::MemoryTransport`] is a paired test fixture, so its counterparty
//!   is known by construction.
//! - Reticulum best-effort acceptance cannot identify its initiator, so it
//!   reports `None`, and an application identity arrives later through a
//!   session proof (plan D6).
//!
//! A subject named by *application bytes* is never placed here. Code that
//! wants "who does this peer claim to be" must carry that separately, so the
//! two can never be confused at a policy boundary.

use crate::{Alpn, PeerID};

/// Which transport carried a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransportKind {
    /// In-process paired fixture.
    Memory,
    /// iroh QUIC.
    Iroh,
    /// Reticulum, over any retinue interface (TCP, direct PHY, ...).
    Reticulum,
    /// Noise over plain TCP: encrypted and mutually authenticated with no
    /// certificate machinery.
    Noise,
    /// A browser-initiated WebRTC data channel. The carrier authenticates no
    /// initiator; link identity instead comes from a host-signed
    /// DTLS-fingerprint challenge, not from the transport itself.
    WebRtc,
    /// An in-process stream between two halves of one resident, such as a
    /// local door's duplex after its own hello. Nothing on the stream
    /// authenticates an initiator; the link is the value both halves derived
    /// from the door's challenge.
    InProcess,
    /// An adapter that did not report which carrier it is. The default
    /// [`crate::Transport::connect_session`] uses this rather than guess.
    Unreported,
}

/// How fast a carrier moves bytes, by order of magnitude.
///
/// A class, not a measurement: it says which budget makes sense, not what a
/// link achieved. A carrier reports the class of its slowest bearer that a
/// session may cross, or nothing when it cannot tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RateClass {
    /// Packet radio and other bearers measured in single kilobits a second.
    Narrowband,
    /// Anonymising overlays, poor cellular and similar: tens to hundreds of
    /// kilobits a second, with long round trips.
    Constrained,
    /// Ordinary IP: megabits a second and up.
    Broadband,
}

/// What the other side of a session learns about this end, worst first
/// (layer_map D7).
///
/// A carrier reports the most the other side may learn: when it cannot tell
/// which of two a session gives, it reports the worse. murm-holder reads the
/// same three values from its own list of carrier classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resolution {
    /// This end's network address or endpoint (iroh, Noise over TCP,
    /// Reticulum over a TCP interface).
    NetworkAddress,
    /// A mesh destination or pseudonym, no network address (Reticulum with
    /// no IP interface).
    MeshPseudonym,
    /// Nothing that links to this end (I2P, onion), or no network at all.
    Hidden,
}

/// Opaque local identifier for the interface a session arrived on.
///
/// Deliberately not a retinue type: `mere-transport` must build without
/// retinue, and the number is meaningful only to the local node (it is not
/// stable across restarts and never goes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IngressInterfaceId(pub u64);

/// Where a session physically arrived, and what its carrier knows about it.
///
/// Outbound sessions carry the same record ([`crate::OutboundSession::context`]).
/// Every fact after `transport` is optional: a carrier fills what it knows and
/// leaves the rest absent, the same rule [`AcceptedSession::peer`] follows.
/// An absent fact is unknown, never a default in disguise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngressContext {
    /// The transport that carried it.
    pub transport: TransportKind,
    /// The local interface it arrived on, when the transport tracks one.
    pub interface: Option<IngressInterfaceId>,
    /// The link it arrived on, when the transport has link identity.
    pub link: Option<[u8; 16]>,
    /// Whether the stream delivers every byte, in order. `Some(false)` means it
    /// may drop or reorder, and a session that needs a byte stream refuses it.
    pub reliable: Option<bool>,
    /// The largest message the carrier moves as one unit, in bytes.
    pub frame_ceiling: Option<u32>,
    /// How fast the carrier moves bytes.
    pub rate: Option<RateClass>,
    /// Whether bytes on this carrier cost the owner money or quota.
    pub metered: Option<bool>,
    /// What the other side learns about this end (layer_map D7).
    pub resolution: Option<Resolution>,
}

impl IngressContext {
    /// Context for a transport with no interface or link identity.
    /// Every carrier fact is absent too.
    pub fn bare(transport: TransportKind) -> Self {
        Self {
            transport,
            interface: None,
            link: None,
            reliable: None,
            frame_ceiling: None,
            rate: None,
            metered: None,
            resolution: None,
        }
    }

    /// Context for the in-process fixture: an in-memory duplex delivers every
    /// byte in order, and crosses no network, so the other side learns
    /// nothing that links to this end.
    pub fn memory() -> Self {
        Self::bare(TransportKind::Memory)
            .with_reliable(true)
            .with_resolution(Resolution::Hidden)
    }

    /// Context for an iroh connection. A QUIC stream is reliable and ordered;
    /// the path's speed and cost are unknown to the carrier. The other side
    /// learns this end's endpoint and, on a direct path, its address.
    pub fn iroh() -> Self {
        Self::bare(TransportKind::Iroh)
            .with_reliable(true)
            .with_resolution(Resolution::NetworkAddress)
    }

    /// Context for a Noise session. Noise over TCP has neither an interface
    /// number nor a link identity, so both stay absent rather than invented.
    /// TCP itself delivers every byte in order, and shows the other side this
    /// end's address. A carrier that runs Noise over something else (I2P)
    /// reports its own.
    pub fn noise() -> Self {
        Self::bare(TransportKind::Noise)
            .with_reliable(true)
            .with_resolution(Resolution::NetworkAddress)
    }

    /// Context for a Reticulum link, carrying the interface it arrived on and
    /// the link it belongs to. Its carrier facts depend on the link mode and
    /// bearers, so the Reticulum carrier adds them.
    pub fn reticulum(interface: IngressInterfaceId, link: [u8; 16]) -> Self {
        Self {
            interface: Some(interface),
            link: Some(link),
            ..Self::bare(TransportKind::Reticulum)
        }
    }

    /// Context for an in-process stream, carrying the link both halves of the
    /// local door derived. There is no interface and no transport identity,
    /// and no network for the other half to learn an address from.
    pub fn in_process(shared_link: [u8; 16]) -> Self {
        Self {
            link: Some(shared_link),
            ..Self::bare(TransportKind::InProcess)
        }
        .with_reliable(true)
        .with_resolution(Resolution::Hidden)
    }

    /// Context for a browser WebRTC data channel. WebRTC has no local
    /// interface number, so that stays absent; the link identity comes from
    /// the host-signed DTLS-fingerprint challenge shared by both ends. What
    /// the other side learns depends on the ICE policy, which this record
    /// does not hold, so that stays absent too.
    pub fn webrtc(shared_link: [u8; 16]) -> Self {
        Self {
            link: Some(shared_link),
            ..Self::bare(TransportKind::WebRtc)
        }
    }

    /// Record whether the stream delivers every byte in order.
    #[must_use]
    pub fn with_reliable(mut self, reliable: bool) -> Self {
        self.reliable = Some(reliable);
        self
    }

    /// Record the carrier's largest single message.
    #[must_use]
    pub fn with_frame_ceiling(mut self, bytes: u32) -> Self {
        self.frame_ceiling = Some(bytes);
        self
    }

    /// Record the carrier's rate class.
    #[must_use]
    pub fn with_rate(mut self, rate: RateClass) -> Self {
        self.rate = Some(rate);
        self
    }

    /// Record whether the carrier's bytes are metered.
    #[must_use]
    pub fn with_metered(mut self, metered: bool) -> Self {
        self.metered = Some(metered);
        self
    }

    /// Record what the other side learns about this end.
    #[must_use]
    pub fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = Some(resolution);
        self
    }

    /// Whether the carrier said the stream may drop or reorder bytes.
    /// Unknown is not unreliable.
    pub fn may_drop(&self) -> bool {
        self.reliable == Some(false)
    }
}

/// An inbound session plus the facts the transport can honestly report.
#[derive(Debug)]
pub struct AcceptedSession<S> {
    /// The bidirectional stream.
    pub stream: S,
    /// The protocol it was accepted for.
    pub protocol: Alpn,
    /// The peer, **only** when the transport authenticated it. See the module
    /// docs: never populated from application bytes.
    pub peer: Option<PeerID>,
    /// Where it arrived.
    pub ingress: IngressContext,
}

impl<S> AcceptedSession<S> {
    /// Build an accepted session.
    pub fn new(stream: S, protocol: Alpn, peer: Option<PeerID>, ingress: IngressContext) -> Self {
        Self {
            stream,
            protocol,
            peer,
            ingress,
        }
    }

    /// Whether the transport authenticated the peer.
    ///
    /// A policy that requires transport identity checks this rather than
    /// unwrapping [`Self::peer`], so the intent is explicit at the call site.
    pub fn is_transport_authenticated(&self) -> bool {
        self.peer.is_some()
    }

    /// Consume the session, returning just the stream.
    ///
    /// For call sites that genuinely do not care about ingress (protocol tests
    /// and the like). Production accept paths should keep the context.
    pub fn into_stream(self) -> S {
        self.stream
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> PeerID {
        use identity::{IdentityProvider, InMemoryProvider};
        PeerID::from_public_key(InMemoryProvider::from_seed([7; 32]).master_public_key())
    }

    #[test]
    fn authenticated_only_when_a_peer_is_present() {
        let authed = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            Some(peer()),
            IngressContext::iroh(),
        );
        assert!(authed.is_transport_authenticated());

        let anonymous = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            None,
            IngressContext::reticulum(IngressInterfaceId(3), [0xab; 16]),
        );
        assert!(
            !anonymous.is_transport_authenticated(),
            "a transport that cannot identify its initiator must not look authenticated"
        );
    }

    #[test]
    fn in_process_context_carries_the_link_and_nothing_else() {
        let ctx = IngressContext::in_process([2u8; 16]);
        assert_eq!(ctx.transport, TransportKind::InProcess);
        assert_eq!(ctx.interface, None);
        assert_eq!(ctx.link, Some([2u8; 16]));
    }

    #[test]
    fn reticulum_context_carries_interface_and_link() {
        let ctx = IngressContext::reticulum(IngressInterfaceId(9), [1u8; 16]);
        assert_eq!(ctx.transport, TransportKind::Reticulum);
        assert_eq!(ctx.interface, Some(IngressInterfaceId(9)));
        assert_eq!(ctx.link, Some([1u8; 16]));
    }

    #[test]
    fn bare_contexts_have_no_bearer_detail() {
        for ctx in [IngressContext::memory(), IngressContext::iroh()] {
            assert!(ctx.interface.is_none());
            assert!(ctx.link.is_none());
        }
        assert_eq!(IngressContext::memory().transport, TransportKind::Memory);
        assert_eq!(IngressContext::iroh().transport, TransportKind::Iroh);
    }

    #[test]
    fn a_webrtc_session_reports_no_transport_authentication() {
        let session = AcceptedSession::new(
            (),
            Alpn::new("murm/sync/v1"),
            None,
            IngressContext::webrtc([0x42; 16]),
        );
        assert!(
            !session.is_transport_authenticated(),
            "the WebRTC carrier authenticates no initiator"
        );
        assert_eq!(session.peer, None);
    }

    #[test]
    fn carrier_facts_are_absent_unless_a_carrier_reports_them() {
        let bare = IngressContext::bare(TransportKind::Unreported);
        assert_eq!(
            (bare.reliable, bare.frame_ceiling, bare.rate, bare.metered),
            (None, None, None, None)
        );
        assert!(!bare.may_drop(), "unknown is not unreliable");
        let reticulum = IngressContext::reticulum(IngressInterfaceId(1), [0; 16]);
        assert_eq!(reticulum.reliable, None);
        assert_eq!(IngressContext::webrtc([0; 16]).reliable, None);
        for ctx in [
            IngressContext::memory(),
            IngressContext::iroh(),
            IngressContext::noise(),
            IngressContext::in_process([0; 16]),
        ] {
            assert_eq!(ctx.reliable, Some(true));
            assert_eq!(ctx.rate, None);
            assert_eq!(ctx.metered, None);
        }
        let radio = reticulum
            .with_reliable(false)
            .with_rate(RateClass::Narrowband)
            .with_frame_ceiling(255)
            .with_metered(false);
        assert!(radio.may_drop());
        assert_eq!(radio.rate, Some(RateClass::Narrowband));
        assert_eq!(radio.frame_ceiling, Some(255));
        assert_eq!(radio.metered, Some(false));
    }

    #[test]
    fn each_context_reports_what_the_other_side_learns_or_nothing() {
        use Resolution::{Hidden, NetworkAddress};
        assert_eq!(IngressContext::iroh().resolution, Some(NetworkAddress));
        assert_eq!(IngressContext::noise().resolution, Some(NetworkAddress));
        assert_eq!(IngressContext::memory().resolution, Some(Hidden));
        assert_eq!(IngressContext::in_process([0; 16]).resolution, Some(Hidden));
        for unknown in [
            IngressContext::bare(TransportKind::Unreported),
            IngressContext::bare(TransportKind::Reticulum),
            IngressContext::reticulum(IngressInterfaceId(1), [0; 16]),
            IngressContext::webrtc([0; 16]),
        ] {
            assert_eq!(unknown.resolution, None, "unknown is not a value");
        }
        let hidden = IngressContext::noise().with_resolution(Hidden);
        assert_eq!(hidden.resolution, Some(Hidden));
        // Worst first, as murm-holder's floor reads them.
        assert!(NetworkAddress < Resolution::MeshPseudonym);
        assert!(Resolution::MeshPseudonym < Hidden);
    }

    #[test]
    fn webrtc_context_carries_the_link_and_no_interface() {
        let ctx = IngressContext::webrtc([2u8; 16]);
        assert_eq!(ctx.transport, TransportKind::WebRtc);
        assert_eq!(ctx.interface, None);
        assert_eq!(ctx.link, Some([2u8; 16]));
    }
}

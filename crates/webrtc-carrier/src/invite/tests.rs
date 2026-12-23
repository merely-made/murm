use super::*;

#[test]
fn hex_round_trips_in_either_case() {
    let id = InviteId::from_bytes([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f,
    ]);
    assert_eq!(id.to_hex(), "000102030405060708090a0b0c0d0e0f");
    assert_eq!(InviteId::parse_hex(&id.to_hex()).expect("parses"), id);
    assert_eq!(
        InviteId::parse_hex("000102030405060708090A0B0C0D0E0F").expect("parses"),
        id
    );
}

#[test]
fn short_and_non_hex_text_is_refused() {
    assert_eq!(
        InviteId::parse_hex("00"),
        Err(InviteIdError::Length {
            expected: INVITE_ID_BYTES,
            got: 2
        })
    );
    assert_eq!(
        InviteId::parse_hex("000102030405060708090a0b0c0d0e0g"),
        Err(InviteIdError::NotHex)
    );
}

#[test]
fn equality_holds_over_the_whole_width() {
    let a = InviteId::from_bytes([7; INVITE_ID_BYTES]);
    let mut tail = [7u8; INVITE_ID_BYTES];
    tail[INVITE_ID_BYTES - 1] = 8;
    assert_ne!(a, InviteId::from_bytes(tail));
    assert_eq!(a, InviteId::from_bytes([7; INVITE_ID_BYTES]));
}

use crate::challenge::NONCE_BYTES;
use crate::fingerprint::{DTLS_FINGERPRINT_BYTES, DtlsFingerprint, FingerprintRole};

#[derive(Clone)]
struct SampleParams {
    rendezvous: InviteId,
    redemption_seed: [u8; 32],
    expected_host_key: [u8; 32],
    network: [u8; 32],
    profile_id: String,
    profile_revision: u64,
    domain: String,
    path: String,
    action: String,
    expires_at_ms: u64,
    max_uses: u32,
    release: ReleaseRefV1,
}

impl SampleParams {
    fn baseline() -> Self {
        Self {
            rendezvous: InviteId::from_bytes([1; INVITE_ID_BYTES]),
            redemption_seed: [2; 32],
            expected_host_key: [3; 32],
            network: [4; 32],
            profile_id: "profile-1".to_owned(),
            profile_revision: 7,
            domain: "mer3ly.net".to_owned(),
            path: "/join/abc123".to_owned(),
            action: "graphshell.read".to_owned(),
            expires_at_ms: 1_800_000_000_000,
            max_uses: 3,
            release: ReleaseRefV1 {
                manifest_blake3: [5; 32],
                publisher_key_id: [6; 32],
            },
        }
    }

    fn build(self) -> InviteV1 {
        self.build_result().expect("the sample params are valid")
    }

    fn build_result(self) -> Result<InviteV1, InviteError> {
        InviteV1::new(
            self.rendezvous,
            self.redemption_seed,
            self.expected_host_key,
            self.network,
            self.profile_id,
            self.profile_revision,
            self.domain,
            self.path,
            self.action,
            self.expires_at_ms,
            self.max_uses,
            self.release,
        )
    }
}

fn sample_invite() -> InviteV1 {
    SampleParams::baseline().build()
}

fn sample_challenge() -> LinkChallenge {
    LinkChallenge::new(
        b"mere/graphshell/v1".to_vec(),
        b"mere-graphshell".to_vec(),
        InviteId::from_bytes([9; INVITE_ID_BYTES]),
        [0x11; NONCE_BYTES],
        [0x22; NONCE_BYTES],
        DtlsFingerprint::new(FingerprintRole::Client, [0xaa; DTLS_FINGERPRINT_BYTES]),
        DtlsFingerprint::new(FingerprintRole::Server, [0xbb; DTLS_FINGERPRINT_BYTES]),
    )
    .expect("valid")
}

#[test]
fn encode_decode_round_trips_every_field() {
    let invite = sample_invite();
    let encoded = invite.encode();
    let decoded = InviteV1::decode(&encoded).expect("decodes");

    assert_eq!(decoded.rendezvous(), invite.rendezvous());
    assert_eq!(decoded.redemption_seed(), invite.redemption_seed());
    assert_eq!(decoded.expected_host_key(), invite.expected_host_key());
    assert_eq!(decoded.network(), invite.network());
    assert_eq!(decoded.profile_id(), invite.profile_id());
    assert_eq!(decoded.profile_revision(), invite.profile_revision());
    assert_eq!(decoded.domain(), invite.domain());
    assert_eq!(decoded.path(), invite.path());
    assert_eq!(decoded.action(), invite.action());
    assert_eq!(decoded.expires_at_ms(), invite.expires_at_ms());
    assert_eq!(decoded.max_uses(), invite.max_uses());
    assert_eq!(decoded.release(), invite.release());
    assert_eq!(decoded.encode(), encoded);
}

#[test]
fn fragment_round_trips_with_and_without_a_leading_hash() {
    let invite = sample_invite();
    let fragment = invite.to_fragment();
    assert!(fragment.starts_with(INVITE_FRAGMENT_PREFIX));

    let parsed = InviteV1::parse_fragment(&fragment).expect("parses without '#'");
    assert_eq!(parsed.encode(), invite.encode());

    let with_hash = format!("#{fragment}");
    let parsed_hash = InviteV1::parse_fragment(&with_hash).expect("parses with '#'");
    assert_eq!(parsed_hash.encode(), invite.encode());
}

#[test]
fn fragment_rejects_the_wrong_prefix() {
    let fragment = sample_invite().to_fragment();
    let body = fragment.strip_prefix(INVITE_FRAGMENT_PREFIX).unwrap();
    let wrong_prefix = format!("mwi2.{body}");
    assert_eq!(
        InviteV1::parse_fragment(&wrong_prefix).unwrap_err(),
        InviteError::BadFragment
    );
    assert_eq!(
        InviteV1::parse_fragment("not a fragment at all").unwrap_err(),
        InviteError::BadFragment
    );
}

#[test]
fn fragment_rejects_a_padding_character() {
    let fragment = sample_invite().to_fragment();
    let mut body = fragment
        .strip_prefix(INVITE_FRAGMENT_PREFIX)
        .unwrap()
        .to_owned();
    body.pop();
    body.push('=');
    let padded = format!("{INVITE_FRAGMENT_PREFIX}{body}");
    assert_eq!(
        InviteV1::parse_fragment(&padded).unwrap_err(),
        InviteError::BadFragment
    );
}

#[test]
fn fragment_rejects_a_character_outside_the_alphabet() {
    let fragment = sample_invite().to_fragment();
    let mut body = fragment
        .strip_prefix(INVITE_FRAGMENT_PREFIX)
        .unwrap()
        .to_owned();
    body.pop();
    body.push('!');
    let bad = format!("{INVITE_FRAGMENT_PREFIX}{body}");
    assert_eq!(
        InviteV1::parse_fragment(&bad).unwrap_err(),
        InviteError::BadFragment
    );
}

#[test]
fn fragment_rejects_an_oversize_body_before_decoding() {
    let huge_body = "A".repeat(MAX_INVITE_BYTES * 2);
    let fragment = format!("{INVITE_FRAGMENT_PREFIX}{huge_body}");
    match InviteV1::parse_fragment(&fragment) {
        Err(InviteError::Oversize { got, max }) => {
            assert_eq!(got, huge_body.len());
            assert_eq!(max, MAX_FRAGMENT_BODY_BYTES);
        },
        other => panic!("expected Oversize, got {other:?}"),
    }
}

#[test]
fn decode_rejects_oversize_input_before_parsing() {
    let bytes = vec![0u8; MAX_INVITE_BYTES + 1];
    assert_eq!(
        InviteV1::decode(&bytes).unwrap_err(),
        InviteError::Oversize {
            got: bytes.len(),
            max: MAX_INVITE_BYTES,
        }
    );
}

#[test]
fn decode_rejects_the_wrong_version() {
    let mut encoded = sample_invite().encode();
    encoded[0] = 0xff;
    encoded[1] = 0xff;
    assert_eq!(
        InviteV1::decode(&encoded).unwrap_err(),
        InviteError::BadVersion { got: 0xffff }
    );
}

#[test]
fn decode_rejects_trailing_bytes() {
    let mut encoded = sample_invite().encode();
    encoded.push(0);
    assert_eq!(
        InviteV1::decode(&encoded).unwrap_err(),
        InviteError::Malformed
    );
}

#[test]
fn decode_rejects_truncation_at_every_field_boundary() {
    let encoded = sample_invite().encode();
    for len in 0..encoded.len() {
        assert!(
            InviteV1::decode(&encoded[..len]).is_err(),
            "prefix of length {len} unexpectedly decoded"
        );
    }
    assert!(InviteV1::decode(&encoded).is_ok());
}

#[test]
fn changing_any_single_field_changes_signing_bytes() {
    let baseline = sample_invite().signing_bytes();

    let base = SampleParams::baseline();
    let mut rendezvous = base.clone();
    rendezvous.rendezvous = InviteId::from_bytes([0xaa; INVITE_ID_BYTES]);
    let mut redemption_seed = base.clone();
    redemption_seed.redemption_seed[0] ^= 0x01;
    let mut expected_host_key = base.clone();
    expected_host_key.expected_host_key[0] ^= 0x01;
    let mut network = base.clone();
    network.network[0] ^= 0x01;
    let mut profile_id = base.clone();
    profile_id.profile_id = "profile-2".to_owned();
    let mut profile_revision = base.clone();
    profile_revision.profile_revision += 1;
    let mut domain = base.clone();
    domain.domain = "example.mer3ly.net".to_owned();
    let mut path = base.clone();
    path.path = "/join/different".to_owned();
    let mut action = base.clone();
    action.action = "graphshell.write".to_owned();
    let mut expires_at_ms = base.clone();
    expires_at_ms.expires_at_ms += 1;
    let mut max_uses = base.clone();
    max_uses.max_uses += 1;
    let mut manifest_blake3 = base.clone();
    manifest_blake3.release.manifest_blake3[0] ^= 0x01;
    let mut publisher_key_id = base.clone();
    publisher_key_id.release.publisher_key_id[0] ^= 0x01;

    let variants = [
        ("rendezvous", rendezvous),
        ("redemption_seed", redemption_seed),
        ("expected_host_key", expected_host_key),
        ("network", network),
        ("profile_id", profile_id),
        ("profile_revision", profile_revision),
        ("domain", domain),
        ("path", path),
        ("action", action),
        ("expires_at_ms", expires_at_ms),
        ("max_uses", max_uses),
        ("manifest_blake3", manifest_blake3),
        ("publisher_key_id", publisher_key_id),
    ];

    let variant_count = variants.len();
    let mut seen = vec![baseline.clone()];
    for (field, params) in variants {
        let signing = params.build().signing_bytes();
        assert_ne!(
            signing, baseline,
            "changing `{field}` left signing_bytes unchanged"
        );
        assert!(
            !seen.contains(&signing),
            "`{field}` collided with an earlier variant"
        );
        seen.push(signing);
    }
    assert_eq!(seen.len(), variant_count + 1);
}

#[test]
fn challenge_and_redemption_signing_bytes_are_domain_separated() {
    let challenge = sample_challenge();
    let subject = [7u8; 32];
    let other_subject = [8u8; 32];

    let transcript = challenge.encode();
    let sig_bytes = challenge_signature_bytes(&challenge);
    let redemption_bytes = redemption_signing_bytes(&challenge, &subject);
    let redemption_other = redemption_signing_bytes(&challenge, &other_subject);

    assert_ne!(sig_bytes, transcript);
    assert_ne!(redemption_bytes, transcript);
    assert_ne!(sig_bytes, redemption_bytes);
    assert_ne!(redemption_bytes, redemption_other);
}

#[test]
fn debug_redacts_the_redemption_seed_but_not_sibling_fields() {
    let seed = [0x42u8; 32];
    let host_key = [3u8; 32];
    let mut params = SampleParams::baseline();
    params.redemption_seed = seed;
    params.expected_host_key = host_key;
    let invite = params.build();

    let rendered = format!("{invite:?}");
    assert!(rendered.contains("[redacted; 32 bytes]"));
    assert!(!rendered.contains(&crate::codec::to_hex_lower(&seed)));
    assert!(!rendered.contains(&format!("{seed:?}")));
    assert!(rendered.contains(&format!("{host_key:?}")));
}

#[test]
fn constructor_rejects_empty_and_oversize_string_fields() {
    let mut empty = SampleParams::baseline();
    empty.action = String::new();
    assert_eq!(
        empty.build_result().unwrap_err(),
        InviteError::FieldEmpty { field: "action" }
    );

    let mut long = SampleParams::baseline();
    long.domain = "x".repeat(MAX_TRANSCRIPT_FIELD_BYTES + 1);
    let got = long.domain.len();
    assert_eq!(
        long.build_result().unwrap_err(),
        InviteError::FieldTooLong {
            field: "domain",
            got,
            max: MAX_TRANSCRIPT_FIELD_BYTES,
        }
    );
}

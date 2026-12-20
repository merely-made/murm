#[inline]
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        acc |= x ^ y;
    }
    core::hint::black_box(acc) == 0
}

pub(crate) fn push_field(out: &mut Vec<u8>, field: &[u8]) {
    out.extend_from_slice(&(field.len() as u64).to_le_bytes());
    out.extend_from_slice(field);
}

pub(crate) fn to_hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

pub(crate) fn to_hex_upper(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

pub(crate) fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn hex_digit_upper(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(crate) fn b64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut chunks = bytes.chunks_exact(3);
    for chunk in &mut chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(B64URL_ALPHABET[usize::try_from(n >> 18 & 0x3f).unwrap()] as char);
        out.push(B64URL_ALPHABET[usize::try_from(n >> 12 & 0x3f).unwrap()] as char);
        out.push(B64URL_ALPHABET[usize::try_from(n >> 6 & 0x3f).unwrap()] as char);
        out.push(B64URL_ALPHABET[usize::try_from(n & 0x3f).unwrap()] as char);
    }
    match chunks.remainder() {
        [] => {},
        &[b0] => {
            let n = u32::from(b0) << 16;
            out.push(B64URL_ALPHABET[usize::try_from(n >> 18 & 0x3f).unwrap()] as char);
            out.push(B64URL_ALPHABET[usize::try_from(n >> 12 & 0x3f).unwrap()] as char);
        },
        &[b0, b1] => {
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.push(B64URL_ALPHABET[usize::try_from(n >> 18 & 0x3f).unwrap()] as char);
            out.push(B64URL_ALPHABET[usize::try_from(n >> 12 & 0x3f).unwrap()] as char);
            out.push(B64URL_ALPHABET[usize::try_from(n >> 6 & 0x3f).unwrap()] as char);
        },
        _ => unreachable!("chunks_exact(3)'s remainder is under 3 bytes"),
    }
    out
}

fn b64url_digit(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

pub(crate) fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    if bytes.contains(&b'=') {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 2);
    let mut chunks = bytes.chunks_exact(4);
    for chunk in &mut chunks {
        let a = b64url_digit(chunk[0])?;
        let b = b64url_digit(chunk[1])?;
        let c = b64url_digit(chunk[2])?;
        let d = b64url_digit(chunk[3])?;
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
    }
    match chunks.remainder() {
        [] => {},
        &[c0, c1] => {
            let a = b64url_digit(c0)?;
            let b = b64url_digit(c1)?;
            let n = (u32::from(a) << 18) | (u32::from(b) << 12);
            out.push((n >> 16) as u8);
        },
        &[c0, c1, c2] => {
            let a = b64url_digit(c0)?;
            let b = b64url_digit(c1)?;
            let c = b64url_digit(c2)?;
            let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        },
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_eq_agrees_with_ordinary_equality() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(&[1, 2, 3], &[1, 2, 3]));
        assert!(!ct_eq(&[1, 2, 3], &[1, 2, 4]));
        assert!(!ct_eq(&[9, 2, 3], &[1, 2, 3]));
        assert!(!ct_eq(&[1, 2, 3], &[1, 2]));
    }

    #[test]
    fn hex_round_trips_in_both_cases() {
        let bytes = [0x00u8, 0x0f, 0xa5, 0xff];
        assert_eq!(to_hex_lower(&bytes), "000fa5ff");
        assert_eq!(to_hex_upper(&bytes), "000FA5FF");
        assert_eq!(hex_digit(b'f'), Some(15));
        assert_eq!(hex_digit(b'F'), Some(15));
        assert_eq!(hex_digit(b'g'), None);
        assert_eq!(hex_digit_upper(b'f'), None);
        assert_eq!(hex_digit_upper(b'F'), Some(15));
    }

    #[test]
    fn push_field_writes_a_little_endian_length() {
        let mut out = Vec::new();
        push_field(&mut out, b"ab");
        assert_eq!(out, vec![2, 0, 0, 0, 0, 0, 0, 0, b'a', b'b']);
    }

    #[test]
    fn matches_the_rfc_4648_test_vectors_unpadded() {
        let vectors: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg"),
            (b"fo", "Zm8"),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg"),
            (b"fooba", "Zm9vYmE"),
            (b"foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in vectors {
            let encoded = b64url_encode(input);
            assert_eq!(&encoded, expected, "encoding {input:?}");
            assert_eq!(
                b64url_decode(expected).as_deref(),
                Some(*input),
                "decoding {expected:?}"
            );
        }
    }

    #[test]
    fn a_32_byte_value_matches_an_independently_computed_encoding() {
        let bytes: Vec<u8> = (0u8..32).collect();
        let expected = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        assert_eq!(b64url_encode(&bytes), expected);
        assert_eq!(b64url_decode(expected).as_deref(), Some(bytes.as_slice()));
    }

    #[test]
    fn decode_rejects_padding_invalid_alphabet_and_impossible_lengths() {
        assert_eq!(b64url_decode("Zg=="), None);
        assert_eq!(b64url_decode("AA=="), None);
        assert_eq!(b64url_decode("A==="), None);

        assert_eq!(b64url_decode("Zm+8"), None);
        assert_eq!(b64url_decode("Zm/8"), None);
        assert_eq!(b64url_decode("Zg!!"), None);

        assert_eq!(b64url_decode("A"), None);
        assert_eq!(b64url_decode("AAAAA"), None);
    }
}

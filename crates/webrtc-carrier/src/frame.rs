use crate::error::FrameError;

pub const FRAME_HEADER_BYTES: usize = 4;

pub const MAX_FRAME_PAYLOAD_BYTES: usize = 65_536 - FRAME_HEADER_BYTES;

pub const MAX_FRAME_BYTES: usize = FRAME_HEADER_BYTES + MAX_FRAME_PAYLOAD_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameHeader {
    payload_len: u32,
}

impl FrameHeader {
    pub fn new(payload_len: usize) -> Result<Self, FrameError> {
        if payload_len > MAX_FRAME_PAYLOAD_BYTES {
            return Err(FrameError::Oversize {
                declared: payload_len as u64,
                max: MAX_FRAME_PAYLOAD_BYTES,
            });
        }
        Ok(Self {
            payload_len: payload_len as u32,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        if bytes.len() < FRAME_HEADER_BYTES {
            return Err(FrameError::ShortHeader {
                needed: FRAME_HEADER_BYTES,
                available: bytes.len(),
            });
        }
        let mut prefix = [0u8; FRAME_HEADER_BYTES];
        prefix.copy_from_slice(&bytes[..FRAME_HEADER_BYTES]);
        let declared = u32::from_be_bytes(prefix);
        if declared as usize > MAX_FRAME_PAYLOAD_BYTES {
            return Err(FrameError::Oversize {
                declared: u64::from(declared),
                max: MAX_FRAME_PAYLOAD_BYTES,
            });
        }
        Ok(Self {
            payload_len: declared,
        })
    }

    pub const fn payload_len(&self) -> usize {
        self.payload_len as usize
    }

    pub const fn frame_len(&self) -> usize {
        FRAME_HEADER_BYTES + self.payload_len as usize
    }

    pub const fn encode(&self) -> [u8; FRAME_HEADER_BYTES] {
        self.payload_len.to_be_bytes()
    }
}

pub fn encode_frame(payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    let header = FrameHeader::new(payload.len())?;
    let mut out = Vec::with_capacity(header.frame_len());
    out.extend_from_slice(&header.encode());
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn encode_frame_into(payload: &[u8], out: &mut Vec<u8>) -> Result<usize, FrameError> {
    let header = FrameHeader::new(payload.len())?;
    out.extend_from_slice(&header.encode());
    out.extend_from_slice(payload);
    Ok(header.frame_len())
}

pub fn decode_frame(buf: &[u8]) -> Result<(&[u8], usize), FrameError> {
    let header = FrameHeader::decode(buf)?;
    let end = header.frame_len();
    if buf.len() < end {
        return Err(FrameError::Incomplete {
            needed: end,
            available: buf.len(),
        });
    }
    Ok((&buf[FRAME_HEADER_BYTES..end], end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_payload() {
        let framed = encode_frame(b"ping").expect("within bounds");
        assert_eq!(framed.len(), FRAME_HEADER_BYTES + 4);
        let (payload, consumed) = decode_frame(&framed).expect("decodes");
        assert_eq!(payload, b"ping");
        assert_eq!(consumed, framed.len());
    }

    #[test]
    fn round_trips_an_empty_payload() {
        let framed = encode_frame(b"").expect("within bounds");
        let (payload, consumed) = decode_frame(&framed).expect("decodes");
        assert!(payload.is_empty());
        assert_eq!(consumed, FRAME_HEADER_BYTES);
    }

    #[test]
    fn decodes_the_first_of_several_frames() {
        let mut buf = Vec::new();
        encode_frame_into(b"one", &mut buf).expect("within bounds");
        encode_frame_into(b"two", &mut buf).expect("within bounds");
        let (first, consumed) = decode_frame(&buf).expect("decodes");
        assert_eq!(first, b"one");
        let (second, _) = decode_frame(&buf[consumed..]).expect("decodes");
        assert_eq!(second, b"two");
    }

    #[test]
    fn a_partial_payload_is_incomplete_not_an_error() {
        let framed = encode_frame(b"ping").expect("within bounds");
        let err = decode_frame(&framed[..FRAME_HEADER_BYTES + 2]).unwrap_err();
        assert_eq!(
            err,
            FrameError::Incomplete {
                needed: FRAME_HEADER_BYTES + 4,
                available: FRAME_HEADER_BYTES + 2,
            }
        );
    }

    #[test]
    fn a_truncated_prefix_is_a_short_header() {
        let err = decode_frame(&[0, 0]).unwrap_err();
        assert_eq!(
            err,
            FrameError::ShortHeader {
                needed: FRAME_HEADER_BYTES,
                available: 2,
            }
        );
    }

    #[test]
    fn the_ceiling_is_inclusive() {
        assert!(FrameHeader::new(MAX_FRAME_PAYLOAD_BYTES).is_ok());
        assert!(FrameHeader::new(MAX_FRAME_PAYLOAD_BYTES + 1).is_err());
    }
}

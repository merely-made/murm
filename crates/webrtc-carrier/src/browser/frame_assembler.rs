use crate::{FRAME_HEADER_BYTES, FrameError, FrameHeader};

#[derive(Debug, Default)]
pub struct FrameAssembler {
    buf: Vec<u8>,
}

impl FrameAssembler {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn pending_len(&self) -> usize {
        self.buf.len()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        loop {
            if self.buf.len() < FRAME_HEADER_BYTES {
                break;
            }
            let header = FrameHeader::decode(&self.buf)?;
            let end = header.frame_len();
            if self.buf.len() < end {
                break;
            }
            frames.push(self.buf[FRAME_HEADER_BYTES..end].to_vec());
            self.buf.drain(..end);
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_FRAME_PAYLOAD_BYTES, encode_frame};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn a_single_chunk_holding_one_whole_frame_decodes_immediately() {
        let framed = encode_frame(b"ping").expect("within bounds");
        let mut assembler = FrameAssembler::new();
        let frames = assembler.push(&framed).expect("decodes");
        assert_eq!(frames, vec![b"ping".to_vec()]);
        assert_eq!(assembler.pending_len(), 0);
    }

    #[wasm_bindgen_test]
    fn a_frame_split_across_several_chunks_waits_for_the_rest() {
        let framed = encode_frame(b"hello world").expect("within bounds");
        let mut assembler = FrameAssembler::new();

        assert!(assembler.push(&framed[..2]).expect("no error").is_empty());
        assert!(assembler.push(&framed[2..6]).expect("no error").is_empty());
        let frames = assembler
            .push(&framed[6..])
            .expect("the final chunk completes it");
        assert_eq!(frames, vec![b"hello world".to_vec()]);
    }

    #[wasm_bindgen_test]
    fn one_chunk_can_complete_more_than_one_frame() {
        let mut framed = encode_frame(b"one").expect("within bounds");
        framed.extend(encode_frame(b"two").expect("within bounds"));
        let mut assembler = FrameAssembler::new();
        let frames = assembler.push(&framed).expect("decodes both");
        assert_eq!(frames, vec![b"one".to_vec(), b"two".to_vec()]);
    }

    #[wasm_bindgen_test]
    fn an_oversize_declared_length_is_rejected_from_the_prefix_alone() {
        let mut assembler = FrameAssembler::new();
        let declared = (MAX_FRAME_PAYLOAD_BYTES as u32) + 1;
        let err = assembler
            .push(&declared.to_be_bytes())
            .expect_err("oversize prefix must be rejected immediately");
        assert_eq!(
            err,
            FrameError::Oversize {
                declared: u64::from(declared),
                max: MAX_FRAME_PAYLOAD_BYTES,
            }
        );
    }

    #[wasm_bindgen_test]
    fn a_frame_exactly_at_the_ceiling_still_assembles() {
        let framed = encode_frame(&vec![7u8; MAX_FRAME_PAYLOAD_BYTES]).expect("at the ceiling");
        let mut assembler = FrameAssembler::new();
        let frames = assembler.push(&framed).expect("decodes");
        assert_eq!(frames[0].len(), MAX_FRAME_PAYLOAD_BYTES);
    }
}

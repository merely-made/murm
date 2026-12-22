use std::io::Cursor;
use std::sync::Arc;

use bao_tree::io::outboard::PreOrderMemOutboard;
use bao_tree::io::sync::{DecodeResponseIter, encode_ranges_validated};
use bao_tree::io::{BaoContentItem, round_up_to_chunks};
use bao_tree::{BaoTree, BlockSize, ByteRanges, ChunkRanges, blake3};

use crate::TransportError;

pub const SLICE_BYTES: u64 = 512 * 1024;

const BLOCK: BlockSize = BlockSize::from_chunk_log(4);
const SIZE_LEN: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("peer does not hold the content")]
    NotHeld,
    #[error("content is {size} bytes, over the limit of {max}")]
    TooLarge { size: u64, max: u64 },
    #[error("content slice at {offset} does not match the digest: {why}")]
    Refused { offset: u64, why: String },
    #[error(transparent)]
    Transport(#[from] TransportError),
}

fn slice_ranges(offset: u64, size: u64) -> ChunkRanges {
    if size == 0 {
        return ChunkRanges::all();
    }
    round_up_to_chunks(&ByteRanges::from(offset..size.min(offset + SLICE_BYTES)))
}

pub struct HeldContent {
    bytes: Arc<[u8]>,
    outboard: PreOrderMemOutboard,
}

impl HeldContent {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        let bytes = bytes.into();
        let outboard = PreOrderMemOutboard::create(&bytes, BLOCK);
        Self { bytes, outboard }
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn digest(&self) -> [u8; 32] {
        *self.outboard.root.as_bytes()
    }

    pub fn slice(&self, offset: u64) -> Option<Vec<u8>> {
        let size = self.bytes.len() as u64;
        if !offset.is_multiple_of(SLICE_BYTES) || (offset >= size && offset != 0) {
            return None;
        }
        let mut out = size.to_le_bytes().to_vec();
        encode_ranges_validated(
            &self.bytes[..],
            &self.outboard,
            &slice_ranges(offset, size),
            &mut out,
        )
        .ok()?;
        Some(out)
    }
}

pub trait ContentSource: Send + Sync {
    fn content(&self, digest: &[u8; 32]) -> Option<Arc<HeldContent>>;
}

pub struct ContentReader {
    digest: [u8; 32],
    max_bytes: u64,
    size: Option<u64>,
    bytes: Vec<u8>,
}

impl ContentReader {
    pub fn new(digest: [u8; 32], max_bytes: u64) -> Self {
        Self {
            digest,
            max_bytes,
            size: None,
            bytes: Vec::new(),
        }
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub fn wanted(&self) -> Option<u64> {
        let have = self.bytes.len() as u64;
        (self.size != Some(have)).then_some(have)
    }

    pub fn accept(&mut self, slice: &[u8]) -> Result<(), ContentError> {
        let Some(offset) = self.wanted() else {
            return Ok(());
        };
        let refused = |why: &str| ContentError::Refused {
            offset,
            why: why.into(),
        };
        let (size, body) = slice
            .split_first_chunk::<SIZE_LEN>()
            .ok_or_else(|| refused("slice has no size"))?;
        let size = u64::from_le_bytes(*size);
        if size > self.max_bytes {
            return Err(ContentError::TooLarge {
                size,
                max: self.max_bytes,
            });
        }
        if self.size.is_some_and(|known| known != size) {
            return Err(refused("size changed between slices"));
        }
        let ranges = slice_ranges(offset, size);
        let mut body = Cursor::new(body);
        let mut verified = Vec::new();
        for item in DecodeResponseIter::new(
            blake3::Hash::from_bytes(self.digest),
            BaoTree::new(size, BLOCK),
            &mut body,
            &ranges,
        ) {
            if let BaoContentItem::Leaf(leaf) = item.map_err(|error| refused(&error.to_string()))? {
                verified.extend_from_slice(&leaf.data);
            }
        }
        if body.position() != body.get_ref().len() as u64 {
            return Err(refused("slice has trailing bytes"));
        }
        if verified.len() as u64 != size.min(offset + SLICE_BYTES) - offset {
            return Err(refused("slice is short"));
        }
        self.bytes.extend_from_slice(&verified);
        self.size = Some(size);
        Ok(())
    }

    pub fn finish(self) -> Option<Vec<u8>> {
        self.wanted().is_none().then_some(self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|at| (at * 31 % 251) as u8).collect()
    }

    #[test]
    fn slices_rebuild_content_of_every_boundary_size() {
        let slice = SLICE_BYTES as usize;
        for len in [
            0,
            1,
            1024,
            16 * 1024 + 1,
            slice - 1,
            slice,
            slice + 1,
            2 * slice + 5,
        ] {
            let held = HeldContent::new(bytes(len));
            assert_eq!(held.digest(), *blake3::hash(&bytes(len)).as_bytes());
            let mut reader = ContentReader::new(held.digest(), len as u64);
            while let Some(offset) = reader.wanted() {
                reader.accept(&held.slice(offset).unwrap()).unwrap();
            }
            assert_eq!(reader.finish().unwrap(), bytes(len), "{len}");
        }
    }

    #[test]
    fn a_changed_moved_or_resized_slice_refuses_and_keeps_what_verified() {
        let held = HeldContent::new(bytes(3 * SLICE_BYTES as usize));
        let mut reader = ContentReader::new(held.digest(), u64::MAX);
        reader.accept(&held.slice(0).unwrap()).unwrap();
        let good = held.slice(SLICE_BYTES).unwrap();

        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        let mut resized = good.clone();
        resized[0] ^= 1;
        let mut trailing = good.clone();
        trailing.push(0);
        let cut = good[..good.len() - 1].to_vec();
        let moved = held.slice(2 * SLICE_BYTES).unwrap();
        for bad in [flipped, resized, trailing, cut, moved, Vec::new()] {
            assert!(matches!(
                reader.accept(&bad),
                Err(ContentError::Refused { offset, .. }) if offset == SLICE_BYTES
            ));
        }
        assert_eq!(reader.wanted(), Some(SLICE_BYTES));
        reader.accept(&good).unwrap();
        assert_eq!(reader.wanted(), Some(2 * SLICE_BYTES));
        assert!(reader.finish().is_none());
    }

    #[test]
    fn content_over_the_limit_refuses_before_its_first_slice() {
        let held = HeldContent::new(bytes(2048));
        let mut reader = ContentReader::new(held.digest(), 2047);
        assert!(matches!(
            reader.accept(&held.slice(0).unwrap()),
            Err(ContentError::TooLarge { size: 2048, .. })
        ));
    }
}

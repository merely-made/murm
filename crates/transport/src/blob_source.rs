use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use iroh_blobs::api::Store;
pub use iroh_blobs::protocol::ChunkRanges;
use iroh_blobs::protocol::Request;
use n0_future::StreamExt;

use crate::blobs::{BlobHash, BlobReadAuthorizer, BlobScope, BlobStore};

#[async_trait]
pub trait BaoReader: Send {
    async fn next(&mut self) -> io::Result<Option<Bytes>>;
}

#[async_trait]
pub trait BlobSource: Send + Sync + 'static {
    async fn allows(&self, scope: BlobScope, peer: &[u8; 32], hash: BlobHash) -> bool;

    async fn children(&self, hash: BlobHash) -> io::Result<Vec<BlobHash>>;

    async fn export_bao(
        &self,
        scope: BlobScope,
        peer: &[u8; 32],
        hash: BlobHash,
        ranges: ChunkRanges,
    ) -> io::Result<Box<dyn BaoReader>>;
}

#[derive(Clone)]
pub struct StoreBlobSource {
    store: Store,
    authorizer: BlobReadAuthorizer,
}

impl StoreBlobSource {
    pub fn new(blobs: &BlobStore, authorizer: BlobReadAuthorizer) -> Self {
        Self {
            store: blobs.store().clone(),
            authorizer,
        }
    }
}

struct StoreBao(std::pin::Pin<Box<dyn n0_future::Stream<Item = io::Result<Bytes>> + Send>>);

#[async_trait]
impl BaoReader for StoreBao {
    async fn next(&mut self) -> io::Result<Option<Bytes>> {
        self.0.next().await.transpose()
    }
}

#[async_trait]
impl BlobSource for StoreBlobSource {
    async fn allows(&self, scope: BlobScope, peer: &[u8; 32], hash: BlobHash) -> bool {
        self.authorizer.allows(scope, peer, hash)
    }

    async fn children(&self, hash: BlobHash) -> io::Result<Vec<BlobHash>> {
        let bytes = self
            .store
            .blobs()
            .get_bytes(hash)
            .await
            .map_err(io::Error::other)?;
        let seq = iroh_blobs::hashseq::HashSeq::try_from(bytes)
            .map_err(|_| io::Error::other("not a hash sequence"))?;
        Ok(seq.iter().map(BlobHash::from).collect())
    }

    async fn export_bao(
        &self,
        _scope: BlobScope,
        _peer: &[u8; 32],
        hash: BlobHash,
        ranges: ChunkRanges,
    ) -> io::Result<Box<dyn BaoReader>> {
        let stream = self
            .store
            .blobs()
            .export_bao(hash, ranges)
            .into_byte_stream()
            .map(|item| item.map_err(io::Error::other));
        Ok(Box::new(StoreBao(Box::pin(stream))))
    }
}

pub(crate) struct Wanted {
    pub hash: BlobHash,
    pub ranges: ChunkRanges,
}

pub(crate) async fn plan_request(
    source: &dyn BlobSource,
    scope: BlobScope,
    peer: &[u8; 32],
    request: &Request,
) -> Option<Vec<Wanted>> {
    match request {
        Request::Get(request) => {
            let root = BlobHash::from(request.hash);
            if !source.allows(scope, peer, root).await {
                return None;
            }
            if request.ranges.is_blob() {
                let (_, ranges) = request.ranges.iter_non_empty_infinite().next()?;
                return Some(vec![Wanted {
                    hash: root,
                    ranges: ranges.clone(),
                }]);
            }
            let children = source.children(root).await.ok()?;
            let mut wanted = Vec::new();
            for (offset, ranges) in request
                .ranges
                .iter_infinite()
                .take(children.len() + 1)
                .enumerate()
            {
                if ranges.is_empty() {
                    continue;
                }
                let hash = if offset == 0 {
                    root
                } else {
                    let child = *children.get(offset - 1)?;
                    if !source.allows(scope, peer, child).await {
                        return None;
                    }
                    child
                };
                wanted.push(Wanted {
                    hash,
                    ranges: ranges.clone(),
                });
            }
            Some(wanted)
        },
        Request::GetMany(request) => {
            let mut wanted = Vec::new();
            for (hash, ranges) in request.hashes.iter().zip(request.ranges.iter_infinite()) {
                if ranges.is_empty() {
                    continue;
                }
                let hash = BlobHash::from(*hash);
                if !source.allows(scope, peer, hash).await {
                    return None;
                }
                wanted.push(Wanted {
                    hash,
                    ranges: ranges.clone(),
                });
            }
            Some(wanted)
        },
        _ => None,
    }
}

pub fn chunk_ranges_to_intervals(ranges: &ChunkRanges) -> Vec<(u64, Option<u64>)> {
    ranges
        .boundaries()
        .chunks(2)
        .map(|pair| (pair[0].0, pair.get(1).map(|end| end.0)))
        .collect()
}

pub fn intervals_to_chunk_ranges(intervals: &[(u64, Option<u64>)]) -> Result<ChunkRanges, String> {
    use bao_tree::ChunkNum;
    let mut ranges = ChunkRanges::empty();
    let mut floor = 0u64;
    for (index, (start, end)) in intervals.iter().enumerate() {
        if *start < floor {
            return Err("intervals must ascend and not overlap".into());
        }
        let piece = match end {
            Some(end) if end > start => ChunkRanges::from(ChunkNum(*start)..ChunkNum(*end)),
            Some(_) => return Err("an interval must not be empty".into()),
            None if index + 1 == intervals.len() => ChunkRanges::from(ChunkNum(*start)..),
            None => return Err("only the last interval may be open".into()),
        };
        floor = end.unwrap_or(u64::MAX);
        ranges |= piece;
    }
    Ok(ranges)
}

pub type SharedBlobSource = Arc<dyn BlobSource>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_round_trip_and_refuse_the_malformed() {
        let ranges = intervals_to_chunk_ranges(&[(0, Some(2)), (5, Some(9)), (12, None)]).unwrap();
        assert_eq!(
            chunk_ranges_to_intervals(&ranges),
            vec![(0, Some(2)), (5, Some(9)), (12, None)]
        );
        assert_eq!(
            chunk_ranges_to_intervals(&ChunkRanges::all()),
            vec![(0, None)]
        );
        assert!(chunk_ranges_to_intervals(&ChunkRanges::empty()).is_empty());
        assert!(intervals_to_chunk_ranges(&[(3, Some(3))]).is_err());
        assert!(intervals_to_chunk_ranges(&[(4, Some(6)), (5, Some(9))]).is_err());
        assert!(intervals_to_chunk_ranges(&[(0, None), (5, Some(9))]).is_err());
    }
}

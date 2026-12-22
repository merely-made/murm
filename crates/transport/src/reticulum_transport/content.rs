use std::sync::Arc;
use std::time::Duration;

use retinue::endpoint::{ResourceSession, ResourceTransferConfig};
use retinue::request::{Request, Response};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::{ReticulumTransport, destination_name_for_alpn};
use crate::content::{ContentError, ContentReader, ContentSource, SLICE_BYTES};
use crate::{Alpn, PeerID, TransportError};

pub const CONTENT_PROTOCOL: &str = "mere/content/v1";

const REQUEST_PATH: &[u8] = b"/content";
const REQUEST_LEN: usize = 40;
const MAX_REQUEST_BYTES: usize = 256;
const MAX_SLICE_BYTES: usize = 2 * SLICE_BYTES as usize;
const MAX_SESSIONS: usize = 8;

impl ReticulumTransport {
    pub async fn serve_content(
        &self,
        source: Arc<dyn ContentSource>,
    ) -> Result<(), TransportError> {
        self.endpoint
            .register_resource(destination_name_for_alpn(&content_alpn()), &[]);
        let slots = Arc::new(Semaphore::new(MAX_SESSIONS));
        let mut sessions = tokio::task::JoinSet::new();
        loop {
            let accepted = self.endpoint.accept_resource().await?;
            while sessions.try_join_next().is_some() {}
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let source = source.clone();
            sessions.spawn(async move {
                let _slot = slot;
                serve_session(accepted.session, source.as_ref()).await;
            });
        }
    }

    pub async fn fetch_content(
        &self,
        peer: PeerID,
        reader: &mut ContentReader,
        idle: Duration,
    ) -> Result<(), ContentError> {
        let (identity, dest) = self.resolve_peer(&peer, &content_alpn()).await?;
        let mut session = timeout(
            self.connect_timeout,
            self.endpoint.open_resource(dest, identity),
        )
        .await
        .map_err(|_| TransportError::Backend("link setup timed out".into()))?
        .map_err(TransportError::from)?;
        session.set_config(ResourceTransferConfig {
            timeout: idle,
            ..ResourceTransferConfig::default()
        });
        while let Some(offset) = reader.wanted() {
            let mut data = reader.digest().to_vec();
            data.extend_from_slice(&offset.to_le_bytes());
            let request = Request::new(REQUEST_PATH, data, 0.0).pack();
            let raw = session
                .request_raw_with_limit(&request, Some(MAX_SLICE_BYTES))
                .await
                .map_err(TransportError::from)?;
            let slice = Response::unpack_with_limit(&raw.packed, MAX_SLICE_BYTES)
                .map_err(|_| TransportError::Backend("content reply is not a response".into()))?
                .data;
            if slice.is_empty() {
                return Err(ContentError::NotHeld);
            }
            reader.accept(&slice)?;
        }
        Ok(())
    }
}

fn content_alpn() -> Alpn {
    Alpn::new(CONTENT_PROTOCOL)
}

async fn serve_session(mut session: ResourceSession, source: &dyn ContentSource) {
    session.set_max_request_size(Some(MAX_REQUEST_BYTES));
    while let Ok(received) = session.receive_request().await {
        let slice = slice_for(&received.request, source).unwrap_or_default();
        if session
            .respond_auto(received.request_id, slice)
            .await
            .is_err()
        {
            return;
        }
    }
}

fn slice_for(request: &Request, source: &dyn ContentSource) -> Option<Vec<u8>> {
    let data: &[u8; REQUEST_LEN] = request.data.as_slice().try_into().ok()?;
    let (digest, offset) = data.split_first_chunk::<32>()?;
    source
        .content(digest)?
        .slice(u64::from_le_bytes(offset.try_into().ok()?))
}

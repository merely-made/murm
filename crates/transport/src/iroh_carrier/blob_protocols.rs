// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The iroh-blobs protocol handlers both iroh carriers serve.

use std::sync::Arc;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};

use crate::blob_source::{SharedBlobSource, StoreBlobSource, plan_request};
use crate::blobs::{BlobPeerAuthorizer, BlobReadAuthorizer, BlobScope, BlobStore};

/// Domain-authorized wrapper around the ordinary iroh-blobs protocol.
///
/// Authorization is evaluated from the transport-authenticated remote key
/// before the peer can name or read any hash in the store.
pub(crate) struct AuthorizedBlobsProtocol {
    pub(crate) inner: iroh_blobs::BlobsProtocol,
    pub(crate) authorizer: BlobPeerAuthorizer,
}

/// Hash-scoped provider for iroh-blobs requests.
///
/// iroh authenticates the remote endpoint and parses each request. Murm asks
/// the [`BlobSource`](crate::blob_source::BlobSource) about every named hash
/// before any byte is written, then writes the source's verified stream for
/// each blob in wire order.
pub(crate) struct ScopedBlobsProtocol {
    pub(crate) source: SharedBlobSource,
    pub(crate) scope: BlobScope,
}

impl std::fmt::Debug for ScopedBlobsProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedBlobsProtocol")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl ProtocolHandler for ScopedBlobsProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        use iroh_blobs::protocol::Request;
        use iroh_blobs::util::SendStream as _;

        let peer = *connection.remote_id().as_bytes();
        while let Ok(mut pair) = iroh_blobs::provider::StreamPair::accept(
            &connection,
            iroh_blobs::provider::events::EventSender::DEFAULT,
        )
        .await
        {
            let request = match pair.read_request().await {
                Ok(request) => request,
                Err(_) => continue,
            };
            let Some(wanted) = plan_request(&*self.source, self.scope, &peer, &request).await
            else {
                connection.close(
                    iroh_blobs::protocol::ERR_PERMISSION,
                    b"hash is not authorized in this blob scope",
                );
                break;
            };
            let source = self.source.clone();
            let scope = self.scope;
            tokio::spawn(async move {
                let tracker = match &request {
                    Request::Get(get) => pair.get_request(|| get.clone()).await,
                    Request::GetMany(many) => pair.get_many_request(|| many.clone()).await,
                    _ => return,
                };
                let Ok(tracker) = tracker else { return };
                let Ok(mut writer) = pair.into_writer(tracker).await else {
                    return;
                };
                let sent: std::io::Result<()> = async {
                    for item in wanted {
                        let mut stream = source
                            .export_bao(scope, &peer, item.hash, item.ranges)
                            .await?;
                        while let Some(piece) = stream.next().await? {
                            writer.inner.send_bytes(piece).await?;
                        }
                    }
                    writer.inner.sync().await
                }
                .await;
                if sent.is_err() {
                    let _ = writer.inner.reset(iroh_blobs::protocol::ERR_INTERNAL);
                }
            });
        }
        Ok(())
    }
}

impl std::fmt::Debug for AuthorizedBlobsProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizedBlobsProtocol")
            .field("admitted_peers", &self.authorizer.peers().len())
            .finish_non_exhaustive()
    }
}

impl ProtocolHandler for AuthorizedBlobsProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.authorizer.allows(connection.remote_id().as_bytes()) {
            return Err(AcceptError::from_err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "peer is not authorized for this blob store",
            )));
        }
        self.inner.accept(connection).await
    }

    async fn shutdown(&self) {
        self.inner.shutdown().await;
    }
}

/// How, and to whom, a transport serves iroh-blobs.
///
/// One choice rather than a store plus two optional authorizers: the three were
/// mutually exclusive in every builder method that set them, and the reader of
/// the bind path had to reconstruct that from a priority chain of `if let`s.
pub(crate) enum BlobServing<'a> {
    /// Do not register the blobs protocol at all.
    None,
    /// Serve the store to any peer that connects.
    Plain(&'a BlobStore),
    /// Serve only peers the domain-owned authorizer admits.
    Authorized(&'a BlobStore, BlobPeerAuthorizer),
    /// Serve only hashes retained by one scope, to that scope's readers.
    Scoped(&'a BlobStore, BlobScope, BlobReadAuthorizer),
    /// Serve only what a source allows for one scope, with no store in this
    /// process.
    Source(SharedBlobSource, BlobScope),
}

/// The one blobs handler a [`BlobServing`] choice registers.
#[derive(Debug)]
pub(crate) enum BlobHandler {
    Plain(iroh_blobs::BlobsProtocol),
    Authorized(AuthorizedBlobsProtocol),
    Scoped(ScopedBlobsProtocol),
}

impl BlobHandler {
    /// The handler for `serving`, or `None` when nothing is served.
    pub(crate) fn from_serving(serving: BlobServing<'_>) -> Option<Self> {
        Some(match serving {
            BlobServing::None => return None,
            BlobServing::Plain(store) => {
                Self::Plain(iroh_blobs::BlobsProtocol::new(store.store(), None))
            },
            BlobServing::Authorized(store, authorizer) => {
                Self::Authorized(AuthorizedBlobsProtocol {
                    inner: iroh_blobs::BlobsProtocol::new(store.store(), None),
                    authorizer,
                })
            },
            BlobServing::Scoped(store, scope, authorizer) => {
                let source: SharedBlobSource = Arc::new(StoreBlobSource::new(store, authorizer));
                Self::Scoped(ScopedBlobsProtocol { source, scope })
            },
            BlobServing::Source(source, scope) => {
                Self::Scoped(ScopedBlobsProtocol { source, scope })
            },
        })
    }
}

impl ProtocolHandler for BlobHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        match self {
            Self::Plain(inner) => inner.accept(connection).await,
            Self::Authorized(inner) => inner.accept(connection).await,
            Self::Scoped(inner) => inner.accept(connection).await,
        }
    }

    async fn shutdown(&self) {
        match self {
            Self::Plain(inner) => inner.shutdown().await,
            Self::Authorized(inner) => inner.shutdown().await,
            Self::Scoped(inner) => inner.shutdown().await,
        }
    }
}

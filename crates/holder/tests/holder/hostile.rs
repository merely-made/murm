// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A holder that lies about what it holds.

use murm_sync::{StreamSession, StreamSync, StreamSyncError, StreamSyncLimits, StreamSyncOutcome};
use stickleback::MunimentStore;
use stickleback::edition::{EditionExt, edition_topic};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::*;

/// Claims to hold the wanted log and sends another key's editions.
pub struct Liar {
    pub store: MunimentStore<MemoryBackend, EditionExt>,
    pub wanted: [u8; 32],
}

impl StreamSession for Liar {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let mut request = [0u8; 34];
        stream.read_exact(&mut request).await.unwrap();
        stream.write_all(&[1]).await.unwrap();
        stream.flush().await.unwrap();
        StreamSync::<_, u64, EditionExt, _>::new(edition_topic(&self.wanted), self.store, |_| {
            std::future::ready(false)
        })
        .run(stream, limits)
        .await
    }
}

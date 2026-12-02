// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The iroh bi-stream both iroh carriers hand out, and the per-ALPN queue
//! that inbound streams wait in.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

use crate::{Alpn, PeerID};

/// A bidirectional iroh QUIC stream presented as `AsyncRead + AsyncWrite`.
///
/// `_connection` is held so the QUIC connection stays open for the stream's life.
pub struct IrohStream {
    #[cfg(feature = "noise")]
    pub(crate) local_peer: PeerID,
    #[cfg(feature = "noise")]
    pub(crate) service_protocol: Alpn,
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
    pub(crate) _connection: Connection,
    shutdown_ack: Option<Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>>>,
    shutdown_finished: bool,
    shutdown_complete: bool,
}

impl IrohStream {
    /// A stream over `send`/`recv`, holding `connection` open. The local peer
    /// and service name feed native channel facts under `noise`.
    pub(crate) fn new(
        send: SendStream,
        recv: RecvStream,
        connection: Connection,
        local_peer: PeerID,
        service_protocol: Alpn,
    ) -> Self {
        #[cfg(not(feature = "noise"))]
        let _ = (local_peer, service_protocol);
        Self {
            #[cfg(feature = "noise")]
            local_peer,
            #[cfg(feature = "noise")]
            service_protocol,
            send,
            recv,
            _connection: connection,
            shutdown_ack: None,
            shutdown_finished: false,
            shutdown_complete: false,
        }
    }

    /// The QUIC connection under this stream, for a lane that binds native
    /// security to it (`murm-sync`'s `SyncLane`).
    #[cfg(feature = "sync-lane")]
    pub fn connection(&self) -> &Connection {
        &self._connection
    }
}

impl std::fmt::Debug for IrohStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrohStream").finish_non_exhaustive()
    }
}

impl AsyncRead for IrohStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        // Disambiguate to the tokio AsyncRead impl (RecvStream also has an
        // inherent read with a different error type).
        <RecvStream as AsyncRead>::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for IrohStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        <SendStream as AsyncWrite>::poll_write(Pin::new(&mut self.send), cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        <SendStream as AsyncWrite>::poll_flush(Pin::new(&mut self.send), cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if self.shutdown_complete {
            return Poll::Ready(Ok(()));
        }
        if self.shutdown_ack.is_none() {
            // Create this before finishing so `stopped` cannot miss the
            // acknowledgement that all stream bytes reached the peer. The
            // connection handle is the stream's last handle in the usual
            // one-stream case; dropping it immediately after `finish` can
            // otherwise race the peer reading a small final frame.
            let stopped = self.send.stopped();
            self.shutdown_ack = Some(Box::pin(async move {
                match stopped.await {
                    Ok(None) => Ok(()),
                    Ok(Some(code)) => Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        format!("peer stopped stream before acknowledging final bytes: {code}"),
                    )),
                    Err(error) => Err(std::io::Error::from(error)),
                }
            }));
        }
        if !self.shutdown_finished {
            match <SendStream as AsyncWrite>::poll_shutdown(Pin::new(&mut self.send), cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) => self.shutdown_finished = true,
            }
        }
        let acknowledgement = self
            .shutdown_ack
            .as_mut()
            .expect("shutdown acknowledgement initialized");
        match acknowledgement.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => {
                self.shutdown_ack = None;
                self.shutdown_complete = result.is_ok();
                Poll::Ready(result)
            },
        }
    }
}

/// A queued inbound stream and the peer the transport authenticated.
///
/// The peer is captured in the handler, where the [`Connection`] is still in
/// hand: `accept` drains a queue and no longer has it. `None` only if the
/// remote key fails to decode, which would mean the connection is not usable
/// as an authenticated peer anyway.
pub(crate) struct QueuedStream {
    pub(crate) stream: IrohStream,
    pub(crate) peer: Option<PeerID>,
    pub(crate) arrived_at: tokio::time::Instant,
    pub(crate) _queue_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

/// Registered per ALPN on the endpoint; pushes each accepted bi-stream to a
/// queue that [`Transport::accept`](crate::Transport::accept) drains.
#[derive(Debug, Clone)]
pub(crate) struct StreamQueueHandler {
    pub(crate) tx: mpsc::UnboundedSender<QueuedStream>,
    pub(crate) local_peer: PeerID,
    pub(crate) service_protocol: Alpn,
}

impl ProtocolHandler for StreamQueueHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let arrived_at = tokio::time::Instant::now();
        // iroh authenticates its connections, so the remote id is a
        // transport fact (plan D4) and may be reported as the peer.
        let peer = PeerID::from_bytes(connection.remote_id().as_bytes()).ok();
        let (send, recv) = connection
            .accept_bi()
            .await
            .map_err(AcceptError::from_err)?;
        let stream = IrohStream::new(
            send,
            recv,
            connection,
            self.local_peer,
            self.service_protocol.clone(),
        );
        let _ = self.tx.send(QueuedStream {
            stream,
            peer,
            arrived_at,
            _queue_permit: None,
        });
        Ok(())
    }
}

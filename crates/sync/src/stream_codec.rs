// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Bounded message framing for LogSync over a byte stream.
//!
//! One frame is a four-byte big-endian length and that many bytes of CBOR.
//! The declared length is checked before any body is buffered, and the bytes a
//! session may read in total are capped, so a peer cannot make the reader
//! allocate or loop without bound. A refusal is recorded in a shared [`Fault`]
//! because the protocol flattens codec errors into strings.
//!
//! Once a session goes live ([`LiveWindow`]), the budget stops being a total
//! and becomes a rate: it renews at the start of every window, so a live
//! session may read at most the budget per window (murm_under_p2mere D37).

use std::io;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::{Buf, BufMut, BytesMut};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;
use tokio_util::codec::{Decoder, Encoder};

const PREFIX: usize = 4;

/// Why the codec refused a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FaultKind {
    /// A frame, declared or about to be sent, exceeds the frame ceiling.
    Oversize,
    /// The session read more bytes than its budget.
    Budget,
}

/// The first refusal a codec made, readable after the protocol has failed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fault(Arc<Mutex<Option<FaultKind>>>);

impl Fault {
    fn record(&self, kind: FaultKind) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_or_insert(kind);
    }

    pub(crate) fn get(&self) -> Option<FaultKind> {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Set when a session enters live mode; from then on the read budget renews
/// every `window`.
#[derive(Clone, Debug)]
pub(crate) struct LiveWindow {
    started: Arc<AtomicBool>,
    window: Duration,
}

impl LiveWindow {
    pub(crate) fn new(window: Duration) -> Self {
        Self {
            started: Arc::new(AtomicBool::new(false)),
            window,
        }
    }

    /// Mark the session live. Bytes read before this count against the
    /// catch-up budget.
    pub(crate) fn start(&self) {
        self.started.store(true, Ordering::Release);
    }

    pub(crate) fn is_live(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

pub(crate) struct CborCodec<M> {
    max_frame: u32,
    max_total: u64,
    read: u64,
    fault: Fault,
    live: LiveWindow,
    window_start: Option<Instant>,
    _message: PhantomData<fn() -> M>,
}

impl<M> CborCodec<M> {
    pub(crate) fn new(max_frame: u32, max_total: u64, fault: Fault, live: LiveWindow) -> Self {
        Self {
            max_frame,
            max_total,
            read: 0,
            fault,
            live,
            window_start: None,
            _message: PhantomData,
        }
    }

    /// In live mode, start a fresh window's budget when the last one ended.
    fn renew(&mut self) {
        if !self.live.is_live() {
            return;
        }
        let now = Instant::now();
        let expired = self
            .window_start
            .is_none_or(|start| now.duration_since(start) >= self.live.window);
        if expired {
            self.window_start = Some(now);
            self.read = 0;
        }
    }

    fn refuse(&self, kind: FaultKind, text: String) -> io::Error {
        self.fault.record(kind);
        io::Error::new(io::ErrorKind::InvalidData, text)
    }
}

impl<M: DeserializeOwned> Decoder for CborCodec<M> {
    type Item = M;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<M>, io::Error> {
        if src.len() < PREFIX {
            return Ok(None);
        }
        let declared = u32::from_be_bytes([src[0], src[1], src[2], src[3]]);
        if declared > self.max_frame {
            return Err(self.refuse(
                FaultKind::Oversize,
                format!("frame of {declared} bytes exceeds {}", self.max_frame),
            ));
        }
        let total = PREFIX + declared as usize;
        if src.len() < total {
            src.reserve(total - src.len());
            return Ok(None);
        }
        self.renew();
        self.read += total as u64;
        if self.read > self.max_total {
            return Err(self.refuse(
                FaultKind::Budget,
                format!("session read budget of {} bytes spent", self.max_total),
            ));
        }
        src.advance(PREFIX);
        let body = src.split_to(declared as usize);
        p2panda_core::cbor::decode_cbor(&body[..])
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
    }
}

impl<M: Serialize> Encoder<M> for CborCodec<M> {
    type Error = io::Error;

    fn encode(&mut self, item: M, dst: &mut BytesMut) -> Result<(), io::Error> {
        let body = p2panda_core::cbor::encode_cbor(&item)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        if body.len() > self.max_frame as usize {
            return Err(self.refuse(
                FaultKind::Oversize,
                format!(
                    "outgoing frame of {} bytes exceeds {}",
                    body.len(),
                    self.max_frame
                ),
            ));
        }
        dst.reserve(PREFIX + body.len());
        dst.put_u32(body.len() as u32);
        dst.extend_from_slice(&body);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(10);

    fn frames(count: usize) -> (BytesMut, u64) {
        let mut writer =
            CborCodec::<Vec<u8>>::new(1024, u64::MAX, Fault::default(), LiveWindow::new(WINDOW));
        let mut bytes = BytesMut::new();
        for _ in 0..count {
            writer.encode(vec![7u8; 90], &mut bytes).unwrap();
        }
        let one = (bytes.len() / count) as u64;
        (bytes, one)
    }

    fn reader(budget: u64, live: &LiveWindow, fault: &Fault) -> CborCodec<Vec<u8>> {
        CborCodec::new(1024, budget, fault.clone(), live.clone())
    }

    #[tokio::test(start_paused = true)]
    async fn catch_up_spends_one_budget() {
        let (mut bytes, one) = frames(3);
        let fault = Fault::default();
        let mut codec = reader(2 * one, &LiveWindow::new(WINDOW), &fault);
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        tokio::time::advance(WINDOW * 3).await;
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        assert!(
            codec.decode(&mut bytes).is_err(),
            "time does not renew catch-up"
        );
        assert_eq!(fault.get(), Some(FaultKind::Budget));
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_budget_renews_each_window() {
        let (mut bytes, one) = frames(5);
        let (live, fault) = (LiveWindow::new(WINDOW), Fault::default());
        let mut codec = reader(2 * one, &live, &fault);
        live.start();
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        tokio::time::advance(WINDOW).await;
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        tokio::time::advance(WINDOW / 2).await;
        assert!(codec.decode(&mut bytes).unwrap().is_some());
        assert!(
            codec.decode(&mut bytes).is_err(),
            "a third frame inside one window is over the rate"
        );
        assert_eq!(fault.get(), Some(FaultKind::Budget));
    }
}

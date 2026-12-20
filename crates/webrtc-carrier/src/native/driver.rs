use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use str0m::channel::{ChannelData, ChannelId, Reliability};
use str0m::net::{Protocol, Receive};
use str0m::{Event, IceConnectionState, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::FrameError;
use crate::fingerprint::FingerprintRole;
use crate::frame::{MAX_FRAME_BYTES, decode_frame};
use crate::native::answerer::fingerprint_from_str0m;
use crate::native::error::NativeError;
use crate::native::session::{
    CarrierConfig, Command, Delivery, SessionFingerprints, Shared, Terminal,
};

const SOCKET_BUFFER_BYTES: usize = 2048;

const MIN_WAIT: Duration = Duration::from_millis(1);

const MAX_WAIT: Duration = Duration::from_secs(1);

const FLUSH_RETRY: Duration = Duration::from_millis(5);

const CLOSE_FLUSH_LIMIT: Duration = Duration::from_secs(5);

const FINISH_DELIVER_LIMIT: Duration = Duration::from_secs(2);

const PEER_GONE_STREAK: u64 = 512;

const MAX_RECEIVE_BUFFER_BYTES: usize = MAX_FRAME_BYTES + 256 * 1024;

fn engine(err: RtcError) -> NativeError {
    NativeError::Engine(err.to_string())
}

fn peer_is_gone(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused
    )
}

enum Wake {
    Command(bool),
    Datagram(std::io::Result<(usize, SocketAddr)>),
    Outbound(Option<Vec<u8>>),
    Timeout,
}

pub(crate) struct Driver {
    rtc: Rtc,
    socket: Arc<UdpSocket>,
    advertised_addr: SocketAddr,
    shared: Arc<Shared>,
    command_rx: watch::Receiver<Command>,
    resume_tx: watch::Sender<u64>,
    outbound_rx: mpsc::Receiver<Vec<u8>>,
    delivery: Delivery,
    opened: Option<oneshot::Sender<()>>,

    channel: Option<ChannelId>,
    rx_buf: Vec<u8>,
    pending_out: Option<Vec<u8>>,
    outbound_open: bool,
    paused: bool,
    closing: bool,
    close_started: bool,
    close_deadline: Option<Instant>,
    disconnect_deadline: Option<Instant>,
    idle_timeout: Duration,
    sctp_window: usize,
    local_role: FingerprintRole,
    finished: bool,
    reset_streak: u64,
    tick: u64,
    published_queue: usize,
}

impl Driver {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        rtc: Rtc,
        socket: Arc<UdpSocket>,
        advertised_addr: SocketAddr,
        shared: Arc<Shared>,
        command_rx: watch::Receiver<Command>,
        resume_tx: watch::Sender<u64>,
        outbound_rx: mpsc::Receiver<Vec<u8>>,
        inbound_tx: mpsc::Sender<Vec<u8>>,
        opened: oneshot::Sender<()>,
        config: &CarrierConfig,
    ) -> Self {
        Self {
            rtc,
            socket,
            advertised_addr,
            shared,
            command_rx,
            resume_tx,
            outbound_rx,
            delivery: Delivery {
                pending: VecDeque::new(),
                hold_limit: config.inbound_queue_frames.max(1),
                tx: inbound_tx,
                closed: false,
            },
            opened: Some(opened),
            channel: None,
            rx_buf: Vec::new(),
            pending_out: None,
            outbound_open: true,
            paused: false,
            closing: false,
            close_started: false,
            close_deadline: None,
            disconnect_deadline: None,
            idle_timeout: config.idle_timeout,
            sctp_window: config.sctp_window_bytes.max(1),
            local_role: config.local_dtls_role,
            finished: false,
            reset_streak: 0,
            tick: 0,
            published_queue: 0,
        }
    }

    pub(crate) async fn run(mut self) -> Result<(), NativeError> {
        let result = self.drive().await;
        self.flush_delivery_on_exit().await;

        let terminal = match &result {
            Ok(()) => Terminal::Closed,
            Err(NativeError::Cancelled) => Terminal::Cancelled,
            Err(NativeError::Write(text)) => Terminal::Write(text.clone()),
            Err(NativeError::Frame(err)) => Terminal::Frame(err.clone()),
            Err(other) => Terminal::Failed(other.to_string()),
        };
        self.shared.set_terminal(terminal);

        result
    }

    async fn drive(&mut self) -> Result<(), NativeError> {
        let socket = Arc::clone(&self.socket);
        let mut buf = vec![0u8; SOCKET_BUFFER_BYTES];

        loop {
            self.shared
                .counters
                .iterations
                .fetch_add(1, Ordering::Relaxed);

            let deadline = self.drain(&socket).await?;

            if !self.rtc.is_alive() || self.finished {
                return Ok(());
            }
            if self
                .disconnect_deadline
                .is_some_and(|at| Instant::now() >= at)
            {
                return Ok(());
            }
            if self.reset_streak >= PEER_GONE_STREAK {
                return Ok(());
            }

            self.refresh_queue();

            self.deliver();
            if self.delivery.closed {
                return Ok(());
            }

            if self.pending_out.is_some() && self.try_flush()? {
                continue;
            }

            if self.closing && !self.close_started && self.close_drained() {
                self.rtc.close().map_err(engine)?;
                self.close_started = true;
                continue;
            }

            let now = Instant::now();
            let wait = self.wait_deadline(deadline, now);
            let take_outbound =
                self.outbound_open && self.pending_out.is_none() && self.channel.is_some();
            let read_socket = self.delivery.pending.len() < self.delivery.hold_limit;

            let wake = tokio::select! {
                biased;
                changed = self.command_rx.changed() => Wake::Command(changed.is_ok()),
                got = socket.recv_from(&mut buf), if read_socket => Wake::Datagram(got),
                frame = self.outbound_rx.recv(), if take_outbound => Wake::Outbound(frame),
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(wait)) => Wake::Timeout,
            };

            match wake {
                Wake::Command(false) => return Err(NativeError::Cancelled),
                Wake::Command(true) => {
                    let command = *self.command_rx.borrow_and_update();
                    match command {
                        Command::Cancel => return Err(NativeError::Cancelled),
                        Command::Close => {
                            if !self.closing {
                                self.closing = true;
                                self.close_deadline = Some(Instant::now() + CLOSE_FLUSH_LIMIT);
                            }
                        },
                        Command::Run => {},
                    }
                },
                Wake::Datagram(Ok((len, source))) => {
                    self.reset_streak = 0;
                    self.shared
                        .counters
                        .datagrams_received
                        .fetch_add(1, Ordering::Relaxed);
                    match Receive::new(Protocol::Udp, source, self.advertised_addr, &buf[..len]) {
                        Ok(receive) => {
                            self.rtc
                                .handle_input(Input::Receive(Instant::now(), receive))
                                .map_err(engine)?;
                        },
                        Err(_) => {
                            self.shared
                                .counters
                                .malformed_datagrams
                                .fetch_add(1, Ordering::Relaxed);
                        },
                    }
                },
                Wake::Datagram(Err(err)) if peer_is_gone(&err) => {
                    self.reset_streak += 1;
                    self.shared
                        .counters
                        .socket_resets
                        .fetch_add(1, Ordering::Relaxed);
                },
                Wake::Datagram(Err(err)) => return Err(NativeError::Socket(err)),
                Wake::Outbound(Some(frame)) => self.pending_out = Some(frame),
                Wake::Outbound(None) => self.outbound_open = false,
                Wake::Timeout => {
                    self.shared
                        .counters
                        .timeouts
                        .fetch_add(1, Ordering::Relaxed);
                    self.rtc
                        .handle_input(Input::Timeout(Instant::now()))
                        .map_err(engine)?;
                },
            }
        }
    }

    async fn drain(&mut self, socket: &UdpSocket) -> Result<Instant, NativeError> {
        loop {
            match self.rtc.poll_output().map_err(engine)? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(transmit) => {
                    self.shared
                        .counters
                        .datagrams_sent
                        .fetch_add(1, Ordering::Relaxed);
                    match socket
                        .send_to(&transmit.contents, transmit.destination)
                        .await
                    {
                        Ok(_) => self.reset_streak = 0,
                        Err(err) if peer_is_gone(&err) => {
                            self.reset_streak += 1;
                            self.shared
                                .counters
                                .socket_resets
                                .fetch_add(1, Ordering::Relaxed);
                        },
                        Err(err) => return Err(NativeError::Socket(err)),
                    }
                },
                Output::Event(event) => self.on_event(event)?,
            }
        }
    }

    fn on_event(&mut self, event: Event) -> Result<(), NativeError> {
        match event {
            Event::ChannelOpen(id, label) => self.on_channel_open(id, label)?,
            Event::ChannelData(data) => self.on_channel_data(data)?,
            Event::ChannelClose(id) => {
                if self.channel == Some(id) {
                    self.channel = None;
                    self.finished = true;
                }
            },
            Event::ChannelBufferedAmountLow(id) => {
                if self.channel == Some(id) {
                    self.shared
                        .counters
                        .low_water_events
                        .fetch_add(1, Ordering::Relaxed);
                }
            },
            Event::Connected => self.capture_fingerprints()?,
            Event::Closed => self.finished = true,
            Event::IceConnectionStateChange(state) => match state {
                IceConnectionState::Disconnected => {
                    self.disconnect_deadline = Some(Instant::now() + self.idle_timeout);
                },
                IceConnectionState::Connected | IceConnectionState::Completed => {
                    self.disconnect_deadline = None;
                },
                _ => {},
            },
            _ => {},
        }
        Ok(())
    }

    fn capture_fingerprints(&mut self) -> Result<(), NativeError> {
        let local = self.rtc.direct_api().local_dtls_fingerprint().clone();
        let Some(remote) = self.rtc.direct_api().remote_dtls_fingerprint().cloned() else {
            return Ok(());
        };

        let (client, server) = match self.local_role {
            FingerprintRole::Server => (
                fingerprint_from_str0m(FingerprintRole::Client, &remote)?,
                fingerprint_from_str0m(FingerprintRole::Server, &local)?,
            ),
            FingerprintRole::Client => (
                fingerprint_from_str0m(FingerprintRole::Client, &local)?,
                fingerprint_from_str0m(FingerprintRole::Server, &remote)?,
            ),
        };
        self.shared
            .set_fingerprints(SessionFingerprints::new(client, server));
        Ok(())
    }

    fn on_channel_open(&mut self, id: ChannelId, label: String) -> Result<(), NativeError> {
        if self.channel.is_some() || label != self.shared.channel_label {
            self.rtc.direct_api().close_data_channel(id);
            return Ok(());
        }

        let policy = self
            .rtc
            .channel(id)
            .and_then(|channel| channel.config().map(|cfg| (cfg.ordered, cfg.reliability)));

        if let Some((ordered, reliability)) = policy {
            if !ordered || reliability != Reliability::Reliable {
                return Err(NativeError::UnreliableChannel {
                    label,
                    ordered,
                    reliability: format!("{reliability:?}"),
                });
            }
        }

        self.channel = Some(id);
        if let Some(mut channel) = self.rtc.channel(id) {
            channel.set_buffered_amount_low_threshold(self.shared.backpressure.low_water_bytes());
        }
        if let Some(tx) = self.opened.take() {
            let _ = tx.send(());
        }
        Ok(())
    }

    fn on_channel_data(&mut self, data: ChannelData) -> Result<(), NativeError> {
        if self.channel != Some(data.id) {
            return Ok(());
        }

        self.rx_buf.extend_from_slice(&data.data);
        if self.rx_buf.len() > MAX_RECEIVE_BUFFER_BYTES {
            return Err(NativeError::ReceiveOverflow {
                len: self.rx_buf.len(),
                max: MAX_RECEIVE_BUFFER_BYTES,
            });
        }

        let mut consumed = 0usize;
        loop {
            match decode_frame(&self.rx_buf[consumed..]) {
                Ok((payload, used)) => {
                    let frame = payload.to_vec();
                    consumed += used;
                    self.shared
                        .counters
                        .frames_received
                        .fetch_add(1, Ordering::Relaxed);
                    self.shared
                        .counters
                        .bytes_received
                        .fetch_add(used as u64, Ordering::Relaxed);
                    self.delivery.pending.push_back(frame);
                },
                Err(FrameError::Incomplete { .. } | FrameError::ShortHeader { .. }) => break,
                Err(err) => {
                    self.rx_buf.drain(..consumed);
                    return Err(NativeError::Frame(err));
                },
            }
        }
        self.rx_buf.drain(..consumed);
        Ok(())
    }

    fn deliver(&mut self) {
        while !self.delivery.pending.is_empty() {
            match self.delivery.tx.try_reserve() {
                Ok(permit) => {
                    let frame = self
                        .delivery
                        .pending
                        .pop_front()
                        .expect("the queue was checked non-empty");
                    permit.send(frame);
                },
                Err(mpsc::error::TrySendError::Full(())) => break,
                Err(mpsc::error::TrySendError::Closed(())) => {
                    self.shared
                        .counters
                        .frames_dropped
                        .fetch_add(self.delivery.pending.len() as u64, Ordering::Relaxed);
                    self.delivery.pending.clear();
                    self.delivery.closed = true;
                    break;
                },
            }
        }
    }

    fn refresh_queue(&mut self) {
        let buffered = match self.channel {
            Some(id) => self
                .rtc
                .channel(id)
                .map_or(0, |mut channel| channel.buffered_amount()),
            None => 0,
        };
        self.shared
            .counters
            .sctp_buffered
            .store(buffered, Ordering::Relaxed);

        let queued = self.shared.counters.queued_bytes();
        self.shared.counters.record_peak(queued);

        let was_paused = self.paused;
        if self.paused {
            if self.shared.backpressure.should_resume(queued) {
                self.paused = false;
                self.shared.counters.resumes.fetch_add(1, Ordering::Relaxed);
            }
        } else if self.shared.backpressure.should_pause(queued) {
            self.paused = true;
            self.shared.counters.pauses.fetch_add(1, Ordering::Relaxed);
        }

        if queued != self.published_queue || was_paused != self.paused {
            self.published_queue = queued;
            self.tick = self.tick.wrapping_add(1);
            let _ = self.resume_tx.send(self.tick);
        }
    }

    fn try_flush(&mut self) -> Result<bool, NativeError> {
        let Some(id) = self.channel else {
            return Ok(false);
        };
        let Some(frame) = self.pending_out.take() else {
            return Ok(false);
        };
        let Some(mut channel) = self.rtc.channel(id) else {
            self.pending_out = Some(frame);
            return Ok(false);
        };

        if channel.buffered_amount() >= self.sctp_window {
            self.pending_out = Some(frame);
            self.shared
                .counters
                .window_holds
                .fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        }

        match channel.write(true, &frame) {
            Ok(true) => {
                let len = frame.len();
                self.shared
                    .counters
                    .queued_outbound
                    .fetch_sub(len, Ordering::Relaxed);
                self.shared
                    .counters
                    .frames_sent
                    .fetch_add(1, Ordering::Relaxed);
                self.shared
                    .counters
                    .bytes_sent
                    .fetch_add(len as u64, Ordering::Relaxed);
                Ok(true)
            },
            Ok(false) => {
                self.pending_out = Some(frame);
                Ok(false)
            },
            Err(err) => Err(NativeError::Write(err.to_string())),
        }
    }

    fn close_drained(&self) -> bool {
        if self.close_deadline.is_some_and(|at| Instant::now() >= at) {
            return true;
        }
        self.pending_out.is_none()
            && self.shared.counters.queued_outbound.load(Ordering::Relaxed) == 0
            && self.shared.counters.sctp_buffered.load(Ordering::Relaxed) == 0
    }

    fn wait_deadline(&self, deadline: Instant, now: Instant) -> Instant {
        let mut wait = deadline;
        if self.paused || self.pending_out.is_some() || !self.delivery.pending.is_empty() {
            wait = wait.min(now + FLUSH_RETRY);
        }
        if self.closing && !self.close_started {
            wait = wait.min(now + FLUSH_RETRY);
        }
        if let Some(at) = self.disconnect_deadline {
            wait = wait.min(at);
        }
        wait = wait.min(now + MAX_WAIT);
        wait.max(now + MIN_WAIT)
    }

    async fn flush_delivery_on_exit(&mut self) {
        let deadline = Instant::now() + FINISH_DELIVER_LIMIT;
        while !self.delivery.pending.is_empty() && !self.delivery.closed {
            self.deliver();
            if self.delivery.pending.is_empty() || Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let left = self.delivery.pending.len();
        if left > 0 {
            self.shared
                .counters
                .frames_dropped
                .fetch_add(left as u64, Ordering::Relaxed);
            self.delivery.pending.clear();
        }
    }
}

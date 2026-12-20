use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::backpressure::Backpressure;
use crate::error::FrameError;
use crate::frame::encode_frame;
use crate::native::driver::Driver;
use crate::native::error::NativeError;

pub const DEFAULT_CHANNEL_LABEL: &str = "mere-graphshell";

pub const DEFAULT_OPEN_TIMEOUT: Duration = Duration::from_secs(20);

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub const DEFAULT_OUTBOUND_QUEUE_FRAMES: usize = 8;

pub const DEFAULT_INBOUND_QUEUE_FRAMES: usize = 64;

pub const DEFAULT_SCTP_WINDOW_BYTES: usize = 16 * 1024;

pub const DEDICATED_SCTP_WINDOW_BYTES: usize = 64 * 1024;

pub const DEDICATED_DRIVER_STACK_BYTES: usize = 8 * 1024 * 1024;

pub const MIN_DEDICATED_DRIVER_STACK_BYTES: usize = 512 * 1024;

const DEDICATED_DRIVER_THREAD_NAME: &str = "mere-webrtc-driver";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DriverPlacement {
    #[default]
    SharedRuntime,
    DedicatedThread {
        stack_bytes: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionFingerprints {
    client: crate::fingerprint::DtlsFingerprint,
    server: crate::fingerprint::DtlsFingerprint,
}

impl SessionFingerprints {
    pub(crate) const fn new(
        client: crate::fingerprint::DtlsFingerprint,
        server: crate::fingerprint::DtlsFingerprint,
    ) -> Self {
        Self { client, server }
    }

    pub const fn client(&self) -> &crate::fingerprint::DtlsFingerprint {
        &self.client
    }

    pub const fn server(&self) -> &crate::fingerprint::DtlsFingerprint {
        &self.server
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarrierConfig {
    pub channel_label: String,
    pub local_dtls_role: crate::fingerprint::FingerprintRole,
    pub backpressure: Backpressure,
    pub open_timeout: Duration,
    pub idle_timeout: Duration,
    pub outbound_queue_frames: usize,
    pub inbound_queue_frames: usize,
    pub sctp_window_bytes: usize,
    pub placement: DriverPlacement,
}

impl Default for CarrierConfig {
    fn default() -> Self {
        Self {
            channel_label: DEFAULT_CHANNEL_LABEL.to_owned(),
            local_dtls_role: crate::fingerprint::FingerprintRole::Server,
            backpressure: Backpressure::default(),
            open_timeout: DEFAULT_OPEN_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            outbound_queue_frames: DEFAULT_OUTBOUND_QUEUE_FRAMES,
            inbound_queue_frames: DEFAULT_INBOUND_QUEUE_FRAMES,
            sctp_window_bytes: DEFAULT_SCTP_WINDOW_BYTES,
            placement: DriverPlacement::default(),
        }
    }
}

impl CarrierConfig {
    #[must_use]
    pub fn dedicated(stack_bytes: usize, sctp_window_bytes: usize) -> Self {
        Self {
            sctp_window_bytes,
            placement: DriverPlacement::DedicatedThread { stack_bytes },
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Terminal {
    Closed,
    Cancelled,
    Write(String),
    Frame(FrameError),
    Failed(String),
}

impl Terminal {
    pub(crate) fn to_error(&self) -> NativeError {
        match self {
            Self::Closed => NativeError::Closed,
            Self::Cancelled => NativeError::Cancelled,
            Self::Write(text) => NativeError::Write(text.clone()),
            Self::Frame(err) => NativeError::Frame(err.clone()),
            Self::Failed(text) => NativeError::Driver(text.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Run,
    Close,
    Cancel,
}

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) queued_outbound: AtomicUsize,
    pub(crate) sctp_buffered: AtomicUsize,
    pub(crate) peak_queued: AtomicUsize,
    pub(crate) pauses: AtomicU64,
    pub(crate) resumes: AtomicU64,
    pub(crate) low_water_events: AtomicU64,
    pub(crate) write_waits: AtomicU64,
    pub(crate) frames_enqueued: AtomicU64,
    pub(crate) frames_sent: AtomicU64,
    pub(crate) frames_received: AtomicU64,
    pub(crate) bytes_sent: AtomicU64,
    pub(crate) bytes_received: AtomicU64,
    pub(crate) datagrams_sent: AtomicU64,
    pub(crate) datagrams_received: AtomicU64,
    pub(crate) malformed_datagrams: AtomicU64,
    pub(crate) socket_resets: AtomicU64,
    pub(crate) iterations: AtomicU64,
    pub(crate) timeouts: AtomicU64,
    pub(crate) frames_dropped: AtomicU64,
    pub(crate) window_holds: AtomicU64,
}

impl Counters {
    pub(crate) fn queued_bytes(&self) -> usize {
        self.queued_outbound
            .load(Ordering::Relaxed)
            .saturating_add(self.sctp_buffered.load(Ordering::Relaxed))
    }

    pub(crate) fn record_peak(&self, queued: usize) {
        self.peak_queued.fetch_max(queued, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) counters: Counters,
    pub(crate) backpressure: Backpressure,
    pub(crate) channel_label: String,
    pub(crate) local_addr: SocketAddr,
    pub(crate) resume_rx: watch::Receiver<u64>,
    pub(crate) terminal: std::sync::Mutex<Option<Terminal>>,
    pub(crate) fingerprints: std::sync::Mutex<Option<SessionFingerprints>>,
}

impl Shared {
    pub(crate) fn set_fingerprints(&self, fingerprints: SessionFingerprints) {
        *self.fingerprints.lock().expect("fingerprint mutex") = Some(fingerprints);
    }

    pub(crate) fn fingerprints(&self) -> Option<SessionFingerprints> {
        *self.fingerprints.lock().expect("fingerprint mutex")
    }

    pub(crate) fn set_terminal(&self, terminal: Terminal) {
        let mut slot = self.terminal.lock().expect("terminal mutex");
        if slot.is_none() {
            *slot = Some(terminal);
        }
    }

    pub(crate) fn terminal_error(&self) -> NativeError {
        self.terminal
            .lock()
            .expect("terminal mutex")
            .as_ref()
            .map_or(NativeError::Closed, Terminal::to_error)
    }

    fn terminal_is_close(&self) -> bool {
        matches!(
            self.terminal.lock().expect("terminal mutex").as_ref(),
            None | Some(Terminal::Closed)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CarrierStats {
    pub queued_outbound: usize,
    pub sctp_buffered: usize,
    pub peak_queued: usize,
    pub pauses: u64,
    pub resumes: u64,
    pub low_water_events: u64,
    pub write_waits: u64,
    pub frames_enqueued: u64,
    pub frames_sent: u64,
    pub frames_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub datagrams_sent: u64,
    pub datagrams_received: u64,
    pub malformed_datagrams: u64,
    pub socket_resets: u64,
    pub iterations: u64,
    pub timeouts: u64,
    pub frames_dropped: u64,
    pub window_holds: u64,
}

impl CarrierStats {
    fn read(counters: &Counters) -> Self {
        let load = |value: &AtomicU64| value.load(Ordering::Relaxed);
        let size = |value: &AtomicUsize| value.load(Ordering::Relaxed);
        Self {
            queued_outbound: size(&counters.queued_outbound),
            sctp_buffered: size(&counters.sctp_buffered),
            peak_queued: size(&counters.peak_queued),
            pauses: load(&counters.pauses),
            resumes: load(&counters.resumes),
            low_water_events: load(&counters.low_water_events),
            write_waits: load(&counters.write_waits),
            frames_enqueued: load(&counters.frames_enqueued),
            frames_sent: load(&counters.frames_sent),
            frames_received: load(&counters.frames_received),
            bytes_sent: load(&counters.bytes_sent),
            bytes_received: load(&counters.bytes_received),
            datagrams_sent: load(&counters.datagrams_sent),
            datagrams_received: load(&counters.datagrams_received),
            malformed_datagrams: load(&counters.malformed_datagrams),
            socket_resets: load(&counters.socket_resets),
            iterations: load(&counters.iterations),
            timeouts: load(&counters.timeouts),
            frames_dropped: load(&counters.frames_dropped),
            window_holds: load(&counters.window_holds),
        }
    }
}

#[derive(Debug)]
pub struct FrameReader {
    rx: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
}

impl FrameReader {
    pub async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, NativeError> {
        match self.rx.recv().await {
            Some(payload) => Ok(Some(payload)),
            None if self.shared.terminal_is_close() => Ok(None),
            None => Err(self.shared.terminal_error()),
        }
    }

    pub fn stats(&self) -> CarrierStats {
        CarrierStats::read(&self.shared.counters)
    }
}

#[derive(Debug, Clone)]
pub struct FrameWriter {
    tx: mpsc::Sender<Vec<u8>>,
    shared: Arc<Shared>,
}

impl FrameWriter {
    pub async fn send_frame(&self, payload: &[u8]) -> Result<(), NativeError> {
        let framed = encode_frame(payload)?;
        let len = framed.len();

        self.await_room().await?;
        self.enqueue(framed, len).await
    }

    pub fn try_send_frame(&self, payload: &[u8]) -> Result<(), NativeError> {
        let framed = encode_frame(payload)?;
        let len = framed.len();
        let queued = self.shared.counters.queued_bytes();
        if self.shared.backpressure.should_pause(queued) {
            return Err(NativeError::WouldBlock {
                queued,
                high_water: self.shared.backpressure.high_water_bytes(),
            });
        }

        self.shared
            .counters
            .queued_outbound
            .fetch_add(len, Ordering::Relaxed);
        match self.tx.try_send(framed) {
            Ok(()) => {
                self.shared
                    .counters
                    .frames_enqueued
                    .fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.unqueue(len);
                Err(NativeError::WouldBlock {
                    queued: self.shared.counters.queued_bytes(),
                    high_water: self.shared.backpressure.high_water_bytes(),
                })
            },
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.unqueue(len);
                Err(self.shared.terminal_error())
            },
        }
    }

    pub async fn send_message(&self, message: Vec<u8>) -> Result<(), NativeError> {
        let len = message.len();
        self.await_room().await?;
        self.enqueue(message, len).await
    }

    async fn await_room(&self) -> Result<(), NativeError> {
        loop {
            let mut resume = self.shared.resume_rx.clone();
            let _seen = *resume.borrow_and_update();
            if !self
                .shared
                .backpressure
                .should_pause(self.shared.counters.queued_bytes())
            {
                return Ok(());
            }
            self.shared
                .counters
                .write_waits
                .fetch_add(1, Ordering::Relaxed);
            if resume.changed().await.is_err() {
                return Err(self.shared.terminal_error());
            }
        }
    }

    async fn enqueue(&self, framed: Vec<u8>, len: usize) -> Result<(), NativeError> {
        self.shared
            .counters
            .queued_outbound
            .fetch_add(len, Ordering::Relaxed);
        match self.tx.send(framed).await {
            Ok(()) => {
                self.shared
                    .counters
                    .frames_enqueued
                    .fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
            Err(_) => {
                self.unqueue(len);
                Err(self.shared.terminal_error())
            },
        }
    }

    fn unqueue(&self, len: usize) {
        self.shared
            .counters
            .queued_outbound
            .fetch_sub(len, Ordering::Relaxed);
    }

    pub fn backpressure(&self) -> Backpressure {
        self.shared.backpressure
    }

    pub fn stats(&self) -> CarrierStats {
        CarrierStats::read(&self.shared.counters)
    }
}

#[derive(Debug)]
pub(crate) enum DriverHandle {
    Task(JoinHandle<Result<(), NativeError>>),
    Thread {
        finished: Arc<AtomicBool>,
        result: oneshot::Receiver<Result<(), NativeError>>,
        thread: Option<std::thread::JoinHandle<()>>,
    },
}

impl DriverHandle {
    fn is_finished(&self) -> bool {
        match self {
            Self::Task(task) => task.is_finished(),
            Self::Thread { finished, .. } => finished.load(Ordering::Acquire),
        }
    }

    async fn join(self) -> Result<(), NativeError> {
        match self {
            Self::Task(task) => match task.await {
                Ok(result) => result,
                Err(err) => Err(NativeError::Join(err.to_string())),
            },
            Self::Thread { result, thread, .. } => match result.await {
                Ok(outcome) => outcome,
                Err(_) => Err(NativeError::Join(dedicated_failure(thread))),
            },
        }
    }
}

fn dedicated_failure(thread: Option<std::thread::JoinHandle<()>>) -> String {
    let Some(thread) = thread else {
        return "the carrier driver thread ended without reporting".to_owned();
    };
    match thread.join() {
        Ok(()) => "the carrier driver thread ended without reporting".to_owned(),
        Err(payload) => {
            let text = payload
                .downcast_ref::<&'static str>()
                .map(|text| (*text).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a payload that is not a string".to_owned());
            format!("the carrier driver thread panicked: {text}")
        },
    }
}

fn spawn_dedicated_driver<F>(stack_bytes: usize, build: F) -> Result<DriverHandle, NativeError>
where
    F: FnOnce() -> Result<Driver, NativeError> + Send + 'static,
{
    let finished = Arc::new(AtomicBool::new(false));
    let (result_tx, result_rx) = oneshot::channel();
    let raise = Arc::clone(&finished);

    let thread = std::thread::Builder::new()
        .name(DEDICATED_DRIVER_THREAD_NAME.to_owned())
        .stack_size(stack_bytes.max(MIN_DEDICATED_DRIVER_STACK_BYTES))
        .spawn(move || {
            let outcome = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let outcome = runtime.block_on(async move {
                        match build() {
                            Ok(driver) => driver.run().await,
                            Err(err) => Err(err),
                        }
                    });
                    drop(runtime);
                    outcome
                },
                Err(err) => Err(NativeError::DriverThread(err)),
            };
            raise.store(true, Ordering::Release);
            let _ = result_tx.send(outcome);
        })
        .map_err(NativeError::DriverThread)?;

    Ok(DriverHandle::Thread {
        finished,
        result: result_rx,
        thread: Some(thread),
    })
}

#[derive(Debug)]
pub struct CarrierControl {
    command: watch::Sender<Command>,
    driver: Option<DriverHandle>,
    shared: Arc<Shared>,
}

impl CarrierControl {
    pub fn cancel(&self) {
        let _ = self.command.send(Command::Cancel);
    }

    pub async fn close(mut self) -> Result<(), NativeError> {
        let _ = self.command.send(Command::Close);
        self.join_task().await
    }

    pub async fn join(mut self) -> Result<(), NativeError> {
        self.join_task().await
    }

    async fn join_task(&mut self) -> Result<(), NativeError> {
        match self.driver.take() {
            Some(driver) => driver.join().await,
            None => Err(NativeError::Join("already joined".to_owned())),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.driver.as_ref().is_some_and(DriverHandle::is_finished)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.shared.local_addr
    }

    pub fn fingerprints(&self) -> Option<SessionFingerprints> {
        self.shared.fingerprints()
    }

    pub fn stats(&self) -> CarrierStats {
        CarrierStats::read(&self.shared.counters)
    }
}

impl Drop for CarrierControl {
    fn drop(&mut self) {
        let _ = self.command.send(Command::Cancel);
    }
}

#[derive(Debug)]
pub struct Carrier {
    reader: FrameReader,
    writer: FrameWriter,
    control: CarrierControl,
}

impl Carrier {
    pub fn into_parts(self) -> (FrameReader, FrameWriter, CarrierControl) {
        (self.reader, self.writer, self.control)
    }

    pub async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, NativeError> {
        self.reader.recv_frame().await
    }

    pub async fn send_frame(&self, payload: &[u8]) -> Result<(), NativeError> {
        self.writer.send_frame(payload).await
    }

    pub fn try_send_frame(&self, payload: &[u8]) -> Result<(), NativeError> {
        self.writer.try_send_frame(payload)
    }

    pub fn backpressure(&self) -> Backpressure {
        self.writer.backpressure()
    }

    pub fn channel_label(&self) -> &str {
        &self.control.shared.channel_label
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.control.local_addr()
    }

    pub fn fingerprints(&self) -> Option<SessionFingerprints> {
        self.control.fingerprints()
    }

    pub fn stats(&self) -> CarrierStats {
        self.control.stats()
    }

    pub fn cancel(&self) {
        self.control.cancel();
    }

    pub async fn close(self) -> Result<(), NativeError> {
        let Self {
            reader,
            writer,
            control,
        } = self;
        drop(writer);
        drop(reader);
        control.close().await
    }
}

pub async fn serve(
    rtc: str0m::Rtc,
    socket: UdpSocket,
    config: CarrierConfig,
) -> Result<Carrier, NativeError> {
    let local_addr = socket.local_addr().map_err(NativeError::Socket)?;
    if local_addr.ip().is_unspecified() {
        return Err(NativeError::NoCandidate(format!(
            "the carrier socket is bound to the unspecified address \
             {local_addr}: `serve` cannot tell str0m which local candidate a \
             datagram arrived on. Bind a concrete address, or call \
             `serve_advertised` with the address the ICE candidates declare."
        )));
    }
    serve_advertised(rtc, socket, config, local_addr).await
}

pub async fn serve_advertised(
    rtc: str0m::Rtc,
    socket: UdpSocket,
    config: CarrierConfig,
    advertised: SocketAddr,
) -> Result<Carrier, NativeError> {
    let local_addr = socket.local_addr().map_err(NativeError::Socket)?;

    let (resume_tx, resume_rx) = watch::channel(0u64);
    let (command_tx, command_rx) = watch::channel(Command::Run);
    let (outbound_tx, outbound_rx) = mpsc::channel(config.outbound_queue_frames.max(1));
    let (inbound_tx, inbound_rx) = mpsc::channel(config.inbound_queue_frames.max(1));
    let (opened_tx, opened_rx) = oneshot::channel();

    let shared = Arc::new(Shared {
        counters: Counters::default(),
        backpressure: config.backpressure,
        channel_label: config.channel_label.clone(),
        local_addr,
        resume_rx,
        terminal: std::sync::Mutex::new(None),
        fingerprints: std::sync::Mutex::new(None),
    });

    let driver = match config.placement {
        DriverPlacement::SharedRuntime => {
            let driver = Driver::new(
                rtc,
                Arc::new(socket),
                advertised,
                Arc::clone(&shared),
                command_rx,
                resume_tx,
                outbound_rx,
                inbound_tx,
                opened_tx,
                &config,
            );
            DriverHandle::Task(tokio::spawn(driver.run()))
        },
        DriverPlacement::DedicatedThread { stack_bytes } => {
            let socket = socket.into_std().map_err(NativeError::Socket)?;
            let driver_shared = Arc::clone(&shared);
            let driver_config = config.clone();
            spawn_dedicated_driver(stack_bytes, move || {
                let socket = match UdpSocket::from_std(socket) {
                    Ok(socket) => socket,
                    Err(err) => {
                        let err = NativeError::Socket(err);
                        driver_shared.set_terminal(Terminal::Failed(err.to_string()));
                        return Err(err);
                    },
                };
                Ok(Driver::new(
                    rtc,
                    Arc::new(socket),
                    advertised,
                    driver_shared,
                    command_rx,
                    resume_tx,
                    outbound_rx,
                    inbound_tx,
                    opened_tx,
                    &driver_config,
                ))
            })?
        },
    };

    let mut control = CarrierControl {
        command: command_tx,
        driver: Some(driver),
        shared: Arc::clone(&shared),
    };

    match tokio::time::timeout(config.open_timeout, opened_rx).await {
        Ok(Ok(())) => {},
        Ok(Err(_)) => {
            let reason = control.join_task().await;
            return Err(match reason {
                Ok(()) => NativeError::Closed,
                Err(err) => err,
            });
        },
        Err(_) => {
            control.cancel();
            let _ = control.join_task().await;
            return Err(NativeError::OpenTimeout {
                label: config.channel_label,
                timeout: config.open_timeout,
            });
        },
    }

    Ok(Carrier {
        reader: FrameReader {
            rx: inbound_rx,
            shared: Arc::clone(&shared),
        },
        writer: FrameWriter {
            tx: outbound_tx,
            shared: Arc::clone(&shared),
        },
        control,
    })
}

pub(crate) struct Delivery {
    pub(crate) pending: VecDeque<Vec<u8>>,
    pub(crate) hold_limit: usize,
    pub(crate) tx: mpsc::Sender<Vec<u8>>,
    pub(crate) closed: bool,
}

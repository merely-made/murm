use std::cell::RefCell;
use std::rc::Rc;

use futures_channel::oneshot;
use js_sys::Uint8Array;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Event, MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelInit, RtcDataChannelState,
    RtcDataChannelType, RtcIceCandidateInit, RtcIceServer, RtcIceTransportPolicy, RtcOfferOptions,
    RtcPeerConnection, RtcPeerConnectionIceEvent, RtcSdpType, RtcSessionDescriptionInit,
};

use crate::{Backpressure, encode_frame};

use super::error::BrowserError;
use super::frame_assembler::FrameAssembler;
use super::send_gate::SendGate;
use super::state::{channel_not_open_error, connection_state_error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCandidate {
    pub candidate: String,
    pub sdp_mid: Option<String>,
    pub sdp_m_line_index: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

impl IceServer {
    pub fn url(url: impl Into<String>) -> Self {
        Self {
            urls: vec![url.into()],
            username: None,
            credential: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IceTransportPolicy {
    #[default]
    All,
    Relay,
}

impl IceTransportPolicy {
    fn to_web_sys(self) -> RtcIceTransportPolicy {
        match self {
            Self::All => RtcIceTransportPolicy::All,
            Self::Relay => RtcIceTransportPolicy::Relay,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BrowserInitiatorConfig {
    pub channel_label: String,
    pub protocol: String,
    pub ice_servers: Vec<IceServer>,
    pub ice_transport_policy: IceTransportPolicy,
    pub backpressure: Backpressure,
}

impl Default for BrowserInitiatorConfig {
    fn default() -> Self {
        Self {
            channel_label: "mere-graphshell".to_string(),
            protocol: "mere/graphshell/v1".to_string(),
            ice_servers: Vec::new(),
            ice_transport_policy: IceTransportPolicy::default(),
            backpressure: Backpressure::default(),
        }
    }
}

struct Inner {
    gate: SendGate,
    assembler: FrameAssembler,
    terminal: Option<BrowserError>,
    wake_waiters: Vec<oneshot::Sender<Result<(), BrowserError>>>,
    open_waiters: Vec<oneshot::Sender<Result<(), BrowserError>>>,
    on_frame: Option<Box<dyn FnMut(Vec<u8>)>>,
    on_closed: Option<Box<dyn FnMut(BrowserError)>>,
    on_local_ice_candidate: Option<Box<dyn FnMut(Option<IceCandidate>)>>,
}

pub struct BrowserInitiator {
    peer: RtcPeerConnection,
    channel: RtcDataChannel,
    inner: Rc<RefCell<Inner>>,
    _on_channel_open: Closure<dyn FnMut(Event)>,
    _on_channel_close: Closure<dyn FnMut(Event)>,
    _on_channel_error: Closure<dyn FnMut(Event)>,
    _on_channel_message: Closure<dyn FnMut(MessageEvent)>,
    _on_buffered_amount_low: Closure<dyn FnMut(Event)>,
    _on_connection_state_change: Closure<dyn FnMut(Event)>,
    _on_ice_candidate: Closure<dyn FnMut(RtcPeerConnectionIceEvent)>,
}

impl BrowserInitiator {
    pub fn new(config: BrowserInitiatorConfig) -> Result<Self, BrowserError> {
        let rtc_config = RtcConfiguration::new();
        if !config.ice_servers.is_empty() {
            let servers = js_sys::Array::new();
            for entry in &config.ice_servers {
                servers.push(&JsValue::from(build_rtc_ice_server(entry)));
            }
            rtc_config.set_ice_servers(&JsValue::from(servers));
        }
        rtc_config.set_ice_transport_policy(config.ice_transport_policy.to_web_sys());
        let peer = RtcPeerConnection::new_with_configuration(&rtc_config)?;

        let dc_init = RtcDataChannelInit::new();
        dc_init.set_ordered(true);
        if !config.protocol.is_empty() {
            dc_init.set_protocol(&config.protocol);
        }
        let channel =
            peer.create_data_channel_with_data_channel_dict(&config.channel_label, &dc_init);
        channel.set_binary_type(RtcDataChannelType::Arraybuffer);
        channel.set_buffered_amount_low_threshold(config.backpressure.low_water_bytes() as u32);

        let inner = Rc::new(RefCell::new(Inner {
            gate: SendGate::new(config.backpressure),
            assembler: FrameAssembler::new(),
            terminal: None,
            wake_waiters: Vec::new(),
            open_waiters: Vec::new(),
            on_frame: None,
            on_closed: None,
            on_local_ice_candidate: None,
        }));

        let on_open = {
            let inner = inner.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                let waiters = std::mem::take(&mut inner.borrow_mut().open_waiters);
                for waiter in waiters {
                    let _ = waiter.send(Ok(()));
                }
            })
        };
        channel.set_onopen(Some(on_open.as_ref().unchecked_ref()));

        let on_close = {
            let inner = inner.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                set_terminal(&inner, BrowserError::ChannelClosed);
            })
        };
        channel.set_onclose(Some(on_close.as_ref().unchecked_ref()));

        let on_error = {
            let inner = inner.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                set_terminal(&inner, BrowserError::ChannelError);
            })
        };
        channel.set_onerror(Some(on_error.as_ref().unchecked_ref()));

        let on_message = {
            let inner = inner.clone();
            Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                on_channel_message(&inner, event);
            })
        };
        channel.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

        let on_buffered_amount_low = {
            let inner = inner.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                let waiters = {
                    let mut inner = inner.borrow_mut();
                    inner.gate.note_buffered_amount_low();
                    std::mem::take(&mut inner.wake_waiters)
                };
                for waiter in waiters {
                    let _ = waiter.send(Ok(()));
                }
            })
        };
        channel.set_onbufferedamountlow(Some(on_buffered_amount_low.as_ref().unchecked_ref()));

        let on_connection_state_change = {
            let inner = inner.clone();
            let peer = peer.clone();
            Closure::<dyn FnMut(Event)>::new(move |_: Event| {
                if let Some(err) = connection_state_error(peer.connection_state()) {
                    set_terminal(&inner, err);
                }
            })
        };
        peer.set_onconnectionstatechange(Some(on_connection_state_change.as_ref().unchecked_ref()));

        let on_ice_candidate = {
            let inner = inner.clone();
            Closure::<dyn FnMut(RtcPeerConnectionIceEvent)>::new(
                move |event: RtcPeerConnectionIceEvent| {
                    let candidate = event.candidate().map(|c| IceCandidate {
                        candidate: c.candidate(),
                        sdp_mid: c.sdp_mid(),
                        sdp_m_line_index: c.sdp_m_line_index(),
                    });
                    let mut taken = inner.borrow_mut().on_local_ice_candidate.take();
                    if let Some(callback) = taken.as_mut() {
                        callback(candidate);
                    }
                    let mut guard = inner.borrow_mut();
                    if guard.on_local_ice_candidate.is_none() {
                        guard.on_local_ice_candidate = taken;
                    }
                },
            )
        };
        peer.set_onicecandidate(Some(on_ice_candidate.as_ref().unchecked_ref()));

        Ok(Self {
            peer,
            channel,
            inner,
            _on_channel_open: on_open,
            _on_channel_close: on_close,
            _on_channel_error: on_error,
            _on_channel_message: on_message,
            _on_buffered_amount_low: on_buffered_amount_low,
            _on_connection_state_change: on_connection_state_change,
            _on_ice_candidate: on_ice_candidate,
        })
    }

    pub async fn create_offer(&self) -> Result<String, BrowserError> {
        let value = JsFuture::from(self.peer.create_offer()).await?;
        let sdp = offer_sdp_field(&value)?;
        let local = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        local.set_sdp(&sdp);
        JsFuture::from(self.peer.set_local_description(&local)).await?;
        Ok(sdp)
    }

    pub async fn create_restart_offer(&self) -> Result<String, BrowserError> {
        let options = RtcOfferOptions::new();
        options.set_ice_restart(true);
        let value = JsFuture::from(self.peer.create_offer_with_rtc_offer_options(&options)).await?;
        let sdp = offer_sdp_field(&value)?;
        let local = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        local.set_sdp(&sdp);
        JsFuture::from(self.peer.set_local_description(&local)).await?;
        Ok(sdp)
    }

    pub async fn set_remote_answer(&self, sdp: &str) -> Result<(), BrowserError> {
        let remote = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        remote.set_sdp(sdp);
        JsFuture::from(self.peer.set_remote_description(&remote)).await?;
        Ok(())
    }

    pub async fn add_remote_ice_candidate(
        &self,
        candidate: &IceCandidate,
    ) -> Result<(), BrowserError> {
        let init = RtcIceCandidateInit::new(&candidate.candidate);
        init.set_sdp_mid(candidate.sdp_mid.as_deref());
        init.set_sdp_m_line_index(candidate.sdp_m_line_index);
        JsFuture::from(
            self.peer
                .add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(&init)),
        )
        .await?;
        Ok(())
    }

    pub async fn end_of_remote_candidates(&self) -> Result<(), BrowserError> {
        JsFuture::from(
            self.peer
                .add_ice_candidate_with_opt_rtc_ice_candidate_init(None),
        )
        .await?;
        Ok(())
    }

    pub fn on_local_ice_candidate(&self, callback: impl FnMut(Option<IceCandidate>) + 'static) {
        self.inner.borrow_mut().on_local_ice_candidate = Some(Box::new(callback));
    }

    pub fn on_frame(&self, callback: impl FnMut(Vec<u8>) + 'static) {
        self.inner.borrow_mut().on_frame = Some(Box::new(callback));
    }

    pub fn on_closed(&self, mut callback: impl FnMut(BrowserError) + 'static) {
        let already = self.inner.borrow().terminal.clone();
        match already {
            Some(err) => callback(err),
            None => self.inner.borrow_mut().on_closed = Some(Box::new(callback)),
        }
    }

    pub async fn wait_until_open(&self) -> Result<(), BrowserError> {
        let receiver = {
            let mut inner = self.inner.borrow_mut();
            if let Some(err) = inner.terminal.clone() {
                return Err(err);
            }
            if self.channel.ready_state() == RtcDataChannelState::Open {
                return Ok(());
            }
            let (sender, receiver) = oneshot::channel();
            inner.open_waiters.push(sender);
            receiver
        };
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(BrowserError::ChannelClosed),
        }
    }

    pub async fn send_frame(&self, payload: &[u8]) -> Result<(), BrowserError> {
        let framed = encode_frame(payload)?;
        loop {
            if let Some(err) = self.inner.borrow().terminal.clone() {
                return Err(err);
            }
            let buffered = self.channel.buffered_amount();
            let ready = self.inner.borrow_mut().gate.may_send_now(&buffered);
            if ready {
                break;
            }
            self.wait_for_buffer_space().await?;
        }
        if let Some(err) = channel_not_open_error(self.channel.ready_state()) {
            return Err(err);
        }
        self.channel
            .send_with_u8_array(&framed)
            .map_err(BrowserError::from)
    }

    async fn wait_for_buffer_space(&self) -> Result<(), BrowserError> {
        let receiver = {
            let mut inner = self.inner.borrow_mut();
            if let Some(err) = inner.terminal.clone() {
                return Err(err);
            }
            let buffered = self.channel.buffered_amount();
            if inner.gate.may_send_now(&buffered) {
                return Ok(());
            }
            let (sender, receiver) = oneshot::channel();
            inner.wake_waiters.push(sender);
            receiver
        };
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(BrowserError::ChannelClosed),
        }
    }

    pub fn buffered_amount(&self) -> u32 {
        self.channel.buffered_amount()
    }

    pub fn is_send_paused(&self) -> bool {
        self.inner.borrow().gate.is_paused()
    }

    pub fn close(&self) {
        self.channel.close();
        self.peer.close();
    }
}

impl Drop for BrowserInitiator {
    fn drop(&mut self) {
        self.channel.set_onopen(None);
        self.channel.set_onclose(None);
        self.channel.set_onerror(None);
        self.channel.set_onmessage(None);
        self.channel.set_onbufferedamountlow(None);
        self.peer.set_onconnectionstatechange(None);
        self.peer.set_onicecandidate(None);

        self.channel.close();
        self.peer.close();
    }
}

fn offer_sdp_field(value: &JsValue) -> Result<String, BrowserError> {
    js_sys::Reflect::get(value, &JsValue::from_str("sdp"))
        .map_err(BrowserError::from)?
        .as_string()
        .ok_or_else(|| BrowserError::Js("createOffer resolved without an sdp string".to_owned()))
}

fn build_rtc_ice_server(entry: &IceServer) -> RtcIceServer {
    let server = RtcIceServer::new();
    let urls = js_sys::Array::new();
    for url in &entry.urls {
        urls.push(&JsValue::from_str(url));
    }
    server.set_urls(&JsValue::from(urls));
    if let Some(username) = &entry.username {
        server.set_username(username);
    }
    if let Some(credential) = &entry.credential {
        server.set_credential(credential);
    }
    server
}

fn on_channel_message(inner: &Rc<RefCell<Inner>>, event: MessageEvent) {
    let buffer = match event.data().dyn_into::<js_sys::ArrayBuffer>() {
        Ok(buffer) => buffer,
        Err(_) => {
            set_terminal(inner, BrowserError::UnexpectedMessageType);
            return;
        },
    };
    let array = Uint8Array::new(&buffer);
    let mut bytes = vec![0u8; array.length() as usize];
    array.copy_to(&mut bytes);

    let mut guard = inner.borrow_mut();
    let frames = match guard.assembler.push(&bytes) {
        Ok(frames) => frames,
        Err(frame_error) => {
            drop(guard);
            set_terminal(inner, BrowserError::from(frame_error));
            return;
        },
    };
    let mut taken = guard.on_frame.take();
    drop(guard);
    if let Some(callback) = taken.as_mut() {
        for frame in frames {
            callback(frame);
        }
    }
    let mut guard = inner.borrow_mut();
    if guard.on_frame.is_none() {
        guard.on_frame = taken;
    }
}

fn set_terminal(inner: &Rc<RefCell<Inner>>, err: BrowserError) {
    let (wake_waiters, open_waiters, on_closed) = {
        let mut guard = inner.borrow_mut();
        if guard.terminal.is_some() {
            return;
        }
        guard.terminal = Some(err.clone());
        (
            std::mem::take(&mut guard.wake_waiters),
            std::mem::take(&mut guard.open_waiters),
            guard.on_closed.take(),
        )
    };
    for waiter in wake_waiters {
        let _ = waiter.send(Err(err.clone()));
    }
    for waiter in open_waiters {
        let _ = waiter.send(Err(err.clone()));
    }
    if let Some(mut callback) = on_closed {
        callback(err);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use wasm_bindgen_test::wasm_bindgen_test;

    use super::*;

    #[wasm_bindgen_test]
    fn dropping_connecting_initiator_detaches_all_browser_handlers() {
        let initiator = BrowserInitiator::new(BrowserInitiatorConfig::default()).unwrap();
        let channel = initiator.channel.clone();
        let peer = initiator.peer.clone();
        assert!(channel.onopen().is_some());
        assert!(channel.onclose().is_some());
        assert!(channel.onerror().is_some());
        assert!(channel.onmessage().is_some());
        assert!(channel.onbufferedamountlow().is_some());
        assert!(peer.onconnectionstatechange().is_some());
        assert!(peer.onicecandidate().is_some());

        drop(initiator);

        assert!(channel.onopen().is_none());
        assert!(channel.onclose().is_none());
        assert!(channel.onerror().is_none());
        assert!(channel.onmessage().is_none());
        assert!(channel.onbufferedamountlow().is_none());
        assert!(peer.onconnectionstatechange().is_none());
        assert!(peer.onicecandidate().is_none());
    }

    #[wasm_bindgen_test]
    fn explicit_close_keeps_handlers_and_reports_terminal_once() {
        let initiator = BrowserInitiator::new(BrowserInitiatorConfig::default()).unwrap();
        let calls = Rc::new(Cell::new(0));
        let observed = calls.clone();
        initiator.on_closed(move |reason| {
            assert_eq!(reason, BrowserError::ChannelClosed);
            observed.set(observed.get() + 1);
        });
        initiator.close();
        assert!(initiator.channel.onclose().is_some());
        assert!(initiator.peer.onconnectionstatechange().is_some());
        let event = Event::new("close").unwrap();
        let callback = initiator.channel.onclose().unwrap();
        callback.call1(&initiator.channel, &event).unwrap();
        callback.call1(&initiator.channel, &event).unwrap();
        assert_eq!(calls.get(), 1);
    }

    #[wasm_bindgen_test]
    fn ice_server_maps_urls_username_and_credential() {
        let entry = IceServer {
            urls: vec!["turn:turn.example.invalid:3478".to_string()],
            username: Some("mere-c3".to_string()),
            credential: Some("s3cr3t".to_string()),
        };
        let built = build_rtc_ice_server(&entry);

        let urls =
            js_sys::Array::from(&js_sys::Reflect::get(&built, &JsValue::from_str("urls")).unwrap());
        assert_eq!(urls.length(), 1);
        assert_eq!(
            urls.get(0).as_string().as_deref(),
            Some("turn:turn.example.invalid:3478")
        );

        let username = js_sys::Reflect::get(&built, &JsValue::from_str("username")).unwrap();
        assert_eq!(username.as_string().as_deref(), Some("mere-c3"));

        let credential = js_sys::Reflect::get(&built, &JsValue::from_str("credential")).unwrap();
        assert_eq!(credential.as_string().as_deref(), Some("s3cr3t"));
    }

    #[wasm_bindgen_test]
    fn bare_stun_server_carries_no_credentials() {
        let entry = IceServer::url("stun:stun.example.invalid:19302");
        assert_eq!(entry.urls, vec!["stun:stun.example.invalid:19302"]);
        let built = build_rtc_ice_server(&entry);

        let username = js_sys::Reflect::get(&built, &JsValue::from_str("username")).unwrap();
        assert!(username.is_undefined());
        let credential = js_sys::Reflect::get(&built, &JsValue::from_str("credential")).unwrap();
        assert!(credential.is_undefined());
    }

    #[wasm_bindgen_test]
    fn ice_transport_policy_maps_to_web_sys() {
        assert_eq!(
            IceTransportPolicy::All.to_web_sys(),
            RtcIceTransportPolicy::All
        );
        assert_eq!(
            IceTransportPolicy::Relay.to_web_sys(),
            RtcIceTransportPolicy::Relay
        );
    }

    #[wasm_bindgen_test]
    fn ice_transport_policy_defaults_to_all() {
        assert_eq!(IceTransportPolicy::default(), IceTransportPolicy::All);
        assert_eq!(
            BrowserInitiatorConfig::default().ice_transport_policy,
            IceTransportPolicy::All
        );
    }

    #[allow(dead_code)]
    fn create_restart_offer_is_exported(
        initiator: &BrowserInitiator,
    ) -> impl std::future::Future<Output = Result<String, BrowserError>> + '_ {
        initiator.create_restart_offer()
    }
}

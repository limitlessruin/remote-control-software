use rcs_net::{
    list_online_peers as net_list_online_peers, ClientEvent, ClientSession, ConnectFailure, FailureKind, ConnectStage, ConnectionRoute,
    HostEvent, HostMediaSender, HostServer, HostServerConfig,
};
use rcs_protocol::{GamepadState, InputEvent, MediaCodec, MouseButton, PeerInfo, PowerAction, Resolution, StreamProfile};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::{runtime::Runtime, task::JoinHandle};

uniffi::setup_scaffolding!();

#[derive(uniffi::Object, Default)]
pub struct DeviceTools {
    inner: Mutex<rcs_tools::Tools>,
}

#[uniffi::export]
impl DeviceTools {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn dispatch(&self, raw: String) -> String {
        self.inner.lock().unwrap().dispatch(&raw)
    }

    pub fn allow_tools(&self, enabled: bool) {
        rcs_net::tools::allow(enabled);
    }

    pub fn tool_connections(&self) -> u32 {
        rcs_net::tools::connections()
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum RcsError {
    #[error("network error: {msg}")]
    Network { msg: String },
    #[error("invalid argument: {msg}")]
    InvalidArgument { msg: String },
    #[error("runtime closed")]
    Closed,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiStreamProfile {
    Office,
    Balanced,
    Gaming,
}

impl From<FfiStreamProfile> for StreamProfile {
    fn from(v: FfiStreamProfile) -> Self {
        match v {
            FfiStreamProfile::Office => Self::Office,
            FfiStreamProfile::Balanced => Self::Balanced,
            FfiStreamProfile::Gaming => Self::Gaming,
        }
    }
}

impl From<StreamProfile> for FfiStreamProfile {
    fn from(v: StreamProfile) -> Self {
        match v {
            StreamProfile::Office => Self::Office,
            StreamProfile::Balanced => Self::Balanced,
            StreamProfile::Gaming => Self::Gaming,
        }
    }
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiConnectionRoute {
    Direct,
    P2pHolePunched,
    PublicRelay,
}

impl From<ConnectionRoute> for FfiConnectionRoute {
    fn from(v: ConnectionRoute) -> Self {
        match v {
            ConnectionRoute::Direct => Self::Direct,
            ConnectionRoute::P2pHolePunched => Self::P2pHolePunched,
            ConnectionRoute::PublicRelay => Self::PublicRelay,
        }
    }
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiMediaCodec {
    H264AnnexB,
    HevcAnnexB,
    PcmS16Le48kStereo,
    Opus48kStereo,
}

impl From<MediaCodec> for FfiMediaCodec {
    fn from(v: MediaCodec) -> Self {
        match v {
            MediaCodec::H264AnnexB => Self::H264AnnexB,
            MediaCodec::HevcAnnexB => Self::HevcAnnexB,
            MediaCodec::PcmS16Le48kStereo => Self::PcmS16Le48kStereo,
            MediaCodec::Opus48kStereo => Self::Opus48kStereo,
        }
    }
}

impl From<FfiMediaCodec> for MediaCodec {
    fn from(v: FfiMediaCodec) -> Self {
        match v {
            FfiMediaCodec::H264AnnexB => Self::H264AnnexB,
            FfiMediaCodec::HevcAnnexB => Self::HevcAnnexB,
            FfiMediaCodec::PcmS16Le48kStereo => Self::PcmS16Le48kStereo,
            FfiMediaCodec::Opus48kStereo => Self::Opus48kStereo,
        }
    }
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiMouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl From<FfiMouseButton> for MouseButton {
    fn from(v: FfiMouseButton) -> Self {
        match v {
            FfiMouseButton::Left => Self::Left,
            FfiMouseButton::Right => Self::Right,
            FfiMouseButton::Middle => Self::Middle,
            FfiMouseButton::Back => Self::Back,
            FfiMouseButton::Forward => Self::Forward,
        }
    }
}

impl From<MouseButton> for FfiMouseButton {
    fn from(v: MouseButton) -> Self {
        match v {
            MouseButton::Left => Self::Left,
            MouseButton::Right => Self::Right,
            MouseButton::Middle => Self::Middle,
            MouseButton::Back => Self::Back,
            MouseButton::Forward => Self::Forward,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiGamepadState {
    pub controller_index: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

impl From<FfiGamepadState> for GamepadState {
    fn from(v: FfiGamepadState) -> Self {
        Self {
            controller_index: v.controller_index,
            buttons: v.buttons,
            left_trigger: v.left_trigger,
            right_trigger: v.right_trigger,
            left_stick_x: v.left_stick_x,
            left_stick_y: v.left_stick_y,
            right_stick_x: v.right_stick_x,
            right_stick_y: v.right_stick_y,
        }
    }
}

impl From<GamepadState> for FfiGamepadState {
    fn from(v: GamepadState) -> Self {
        Self {
            controller_index: v.controller_index,
            buttons: v.buttons,
            left_trigger: v.left_trigger,
            right_trigger: v.right_trigger,
            left_stick_x: v.left_stick_x,
            left_stick_y: v.left_stick_y,
            right_stick_x: v.right_stick_x,
            right_stick_y: v.right_stick_y,
        }
    }
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiInputEvent {
    MouseMoveAbsolute { x: f32, y: f32 },
    MouseMoveRelative { dx: i32, dy: i32 },
    MouseButton { button: FfiMouseButton, pressed: bool },
    MouseWheel { dx: i32, dy: i32 },
    Key { hid_usage: u16, pressed: bool },
    Gamepad { state: FfiGamepadState },
    NextDisplay,
}

impl From<FfiInputEvent> for InputEvent {
    fn from(v: FfiInputEvent) -> Self {
        match v {
            FfiInputEvent::MouseMoveAbsolute { x, y } => Self::MouseMoveAbsolute { x, y },
            FfiInputEvent::MouseMoveRelative { dx, dy } => Self::MouseMoveRelative { dx, dy },
            FfiInputEvent::MouseButton { button, pressed } => Self::MouseButton {
                button: button.into(),
                pressed,
            },
            FfiInputEvent::MouseWheel { dx, dy } => Self::MouseWheel { dx, dy },
            FfiInputEvent::Key { hid_usage, pressed } => Self::Key { hid_usage, pressed },
            FfiInputEvent::NextDisplay => Self::NextDisplay,
            FfiInputEvent::Gamepad { state } => Self::Gamepad(state.into()),
        }
    }
}

impl From<InputEvent> for FfiInputEvent {
    fn from(v: InputEvent) -> Self {
        match v {
            InputEvent::MouseMoveAbsolute { x, y } => Self::MouseMoveAbsolute { x, y },
            InputEvent::MouseMoveRelative { dx, dy } => Self::MouseMoveRelative { dx, dy },
            InputEvent::MouseButton { button, pressed } => Self::MouseButton {
                button: button.into(),
                pressed,
            },
            InputEvent::MouseWheel { dx, dy } => Self::MouseWheel { dx, dy },
            InputEvent::Key { hid_usage, pressed } => Self::Key { hid_usage, pressed },
            InputEvent::NextDisplay => Self::NextDisplay,
            InputEvent::Gamepad(state) => Self::Gamepad {
                state: state.into(),
            },
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPeerInfo {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub lan_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub quic_port: u16,
}

impl From<PeerInfo> for FfiPeerInfo {
    fn from(p: PeerInfo) -> Self {
        Self {
            device_id: p.device_id,
            name: p.name,
            platform: p.platform,
            lan_addrs: p.lan_addrs,
            public_addr: p.public_addr,
            quic_port: p.quic_port,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiVideoFrame {
    pub codec: FfiMediaCodec,
    pub is_keyframe: bool,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAudioFrame {
    pub codec: FfiMediaCodec,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionInfo {
    pub can_switch_display: bool,
    /// Whether `set_max_height` has an effect.
    pub can_scale: bool,
    /// Whether `power` may be used.
    pub can_power: bool,
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: FfiMediaCodec,
    pub route: FfiConnectionRoute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiSize {
    pub width: u32,
    pub height: u32,
}

impl From<(u32, u32)> for FfiSize {
    fn from((width, height): (u32, u32)) -> Self {
        Self { width, height }
    }
}

/// The host's desktop, whose size the client may choose.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDisplayInfo {
    pub current: FfiSize,
    pub original: FfiSize,
    pub sizes: Vec<FfiSize>,
    /// Why the last request was not met, or not exactly.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPowerAction {
    Sleep,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiResolution {
    Original,
    /// The shape of this device's screen.
    Shape { size: FfiSize },
    Listed { size: FfiSize },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiClientStats {
    pub rtt_us: u64,
    pub video_frames_received: u64,
    pub video_frames_dropped: u64,
    pub audio_frames_received: u64,
    /// The way the session takes now. It can change while connected.
    pub route: FfiConnectionRoute,
}

#[uniffi::export]
pub fn list_online_peers(relay_addr: String, token: String) -> Result<Vec<FfiPeerInfo>, RcsError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| RcsError::Network { msg: e.to_string() })?;
    let peers = rt
        .block_on(net_list_online_peers(&relay_addr, &token))
        .map_err(|e| RcsError::Network {
            msg: format!("{e:#}"),
        })?;
    Ok(peers.into_iter().map(Into::into).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiConnectStage {
    FindingDevice,
    Direct,
    Relay,
    Handshake,
}

impl From<ConnectStage> for FfiConnectStage {
    fn from(stage: ConnectStage) -> Self {
        match stage {
            ConnectStage::FindingDevice => Self::FindingDevice,
            ConnectStage::Direct => Self::Direct,
            ConnectStage::Relay => Self::Relay,
            ConnectStage::Handshake => Self::Handshake,
        }
    }
}

/// Stops the connection attempt it was passed to. The attempt then fails with `Closed`.
#[derive(Default, uniffi::Object)]
pub struct ConnectCancel(tokio::sync::Notify);

#[uniffi::export]
impl ConnectCancel {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn cancel(&self) {
        self.0.notify_one();
    }
}

// The messages of failed attempts and of `on_disconnected` begin with the kind of the failure, as in
// `[offline] …`. See `ConnectFailure::coded`.
fn run_attempt(
    rt: &Runtime,
    cancel: &ConnectCancel,
    attempt: impl std::future::Future<Output = anyhow::Result<ClientSession>>,
) -> Result<ClientSession, RcsError> {
    rt.block_on(async {
        let result = tokio::select! {
            biased;
            _ = cancel.0.notified() => None,
            result = attempt => Some(result),
        };
        match result {
            Some(result) => result.map_err(|e| RcsError::Network { msg: ConnectFailure::of(&e).coded() }),
            None => {
                // Let QUIC tell the host that the connection is gone.
                tokio::time::sleep(Duration::from_millis(50)).await;
                Err(RcsError::Closed)
            }
        }
    })
}

#[uniffi::export(callback_interface)]
pub trait RcsClientCallback: Send + Sync {
    fn on_connect_stage(&self, stage: FfiConnectStage);
    fn on_wallpaper(&self, jpeg: Vec<u8>);
    fn on_video_frame(&self, frame: FfiVideoFrame);
    fn on_audio_frame(&self, frame: FfiAudioFrame);
    fn on_clipboard_text(&self, text: String);
    /// `set_resolution` may be used from now on. Comes again after every change.
    fn on_display(&self, info: FfiDisplayInfo);
    fn on_disconnected(&self, reason: String);
}

#[uniffi::export(callback_interface)]
pub trait RcsHostCallback: Send + Sync {
    fn on_client_connected(&self, peer_addr: String, client_name: String, profile: FfiStreamProfile);
    fn on_client_disconnected(&self, peer_addr: String);
    fn on_input(&self, event: FfiInputEvent);
    fn on_request_keyframe(&self);
    fn on_power(&self, action: FfiPowerAction);
    fn on_clipboard_text(&self, text: String);
}

#[derive(uniffi::Object)]
pub struct RcsClient {
    rt: Runtime,
    info: FfiSessionInfo,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<ClientCmd>,
    stats: Arc<Mutex<FfiClientStats>>,
    task: Option<JoinHandle<()>>,
}

impl Drop for RcsClient {
    fn drop(&mut self) {
        self.disconnect();
        finish(&self.rt, self.task.take());
    }
}

/// Lets the task of a session say goodbye, which it cannot once its runtime is gone. That task ends
/// soon by itself. On a thread of a runtime, tokio does not allow waiting.
fn finish(rt: &Runtime, task: Option<JoinHandle<()>>) {
    if let (Some(task), Err(_)) = (task, tokio::runtime::Handle::try_current()) {
        let _ = rt.block_on(async { tokio::time::timeout(Duration::from_millis(500), task).await });
    }
}

enum ClientCmd {
    Input(InputEvent),
    RequestKeyFrame,
    Clipboard(String),
    MaxHeight(u32),
    Resolution(Resolution),
    Power(PowerAction),
    UpdateConfig {
        fps: u32,
        bitrate_kbps: u32,
        profile: StreamProfile,
    },
    Close,
}

#[uniffi::export]
impl RcsClient {
    #[uniffi::constructor]
    pub fn connect(
        server_addr: String,
        token: String,
        client_name: String,
        profile: FfiStreamProfile,
        cancel: Arc<ConnectCancel>,
        callback: Box<dyn RcsClientCallback>,
    ) -> Result<Arc<Self>, RcsError> {
        let addr: SocketAddr = server_addr
            .parse()
            .map_err(|e| RcsError::InvalidArgument {
                msg: format!("invalid socket address '{server_addr}': {e}"),
            })?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .map_err(|e| RcsError::Network { msg: e.to_string() })?;

        let on_stage = |stage: ConnectStage| callback.on_connect_stage(stage.into());
        let session = run_attempt(
            &rt,
            &cancel,
            ClientSession::connect_observed(addr, token, client_name, profile.into(), &on_stage),
        )?;

        Ok(Self::from_session(rt, session, callback))
    }

    #[uniffi::constructor]
    pub fn connect_via_relay(
        relay_addr: String,
        relay_token: String,
        target_device_id: String,
        token: String,
        client_name: String,
        profile: FfiStreamProfile,
        force_relay: bool,
        cancel: Arc<ConnectCancel>,
        callback: Box<dyn RcsClientCallback>,
    ) -> Result<Arc<Self>, RcsError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .map_err(|e| RcsError::Network { msg: e.to_string() })?;

        let on_stage = |stage: ConnectStage| callback.on_connect_stage(stage.into());
        let session = run_attempt(
            &rt,
            &cancel,
            ClientSession::connect_via_relay_observed(
                &relay_addr,
                relay_token,
                target_device_id,
                token,
                client_name,
                profile.into(),
                force_relay,
                &on_stage,
            ),
        )?;

        Ok(Self::from_session(rt, session, callback))
    }

    pub fn session_info(&self) -> FfiSessionInfo {
        self.info.clone()
    }

    pub fn send_input(&self, event: FfiInputEvent) -> Result<(), RcsError> {
        self.cmd_tx
            .send(ClientCmd::Input(event.into()))
            .map_err(|_| RcsError::Closed)
    }

    pub fn request_keyframe(&self) -> Result<(), RcsError> {
        self.cmd_tx
            .send(ClientCmd::RequestKeyFrame)
            .map_err(|_| RcsError::Closed)
    }

    /// Asks the host for a smaller picture. 0 is the original size.
    pub fn set_max_height(&self, height: u32) -> Result<(), RcsError> {
        self.cmd_tx
            .send(ClientCmd::MaxHeight(height))
            .map_err(|_| RcsError::Closed)
    }

    pub fn power(&self, action: FfiPowerAction) -> Result<(), RcsError> {
        let action = match action {
            FfiPowerAction::Sleep => PowerAction::Sleep,
            FfiPowerAction::Restart => PowerAction::Restart,
        };
        self.cmd_tx.send(ClientCmd::Power(action)).map_err(|_| RcsError::Closed)
    }

    /// Changes the host's desktop until this client leaves. Only after `on_display`.
    pub fn set_resolution(&self, wanted: FfiResolution) -> Result<(), RcsError> {
        let wanted = match wanted {
            FfiResolution::Original => Resolution::Original,
            FfiResolution::Shape { size } => Resolution::Shape(size.width, size.height),
            FfiResolution::Listed { size } => Resolution::Listed(size.width, size.height),
        };
        self.cmd_tx.send(ClientCmd::Resolution(wanted)).map_err(|_| RcsError::Closed)
    }

    pub fn send_clipboard(&self, text: String) -> Result<(), RcsError> {
        self.cmd_tx
            .send(ClientCmd::Clipboard(text))
            .map_err(|_| RcsError::Closed)
    }

    pub fn update_config(
        &self,
        fps: u32,
        bitrate_kbps: u32,
        profile: FfiStreamProfile,
    ) -> Result<(), RcsError> {
        self.cmd_tx
            .send(ClientCmd::UpdateConfig {
                fps,
                bitrate_kbps,
                profile: profile.into(),
            })
            .map_err(|_| RcsError::Closed)
    }

    pub fn stats(&self) -> FfiClientStats {
        self.stats
            .lock()
            .map(|g| g.clone())
            .unwrap_or(FfiClientStats {
                rtt_us: 0,
                video_frames_received: 0,
                video_frames_dropped: 0,
                audio_frames_received: 0,
                route: FfiConnectionRoute::PublicRelay,
            })
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(ClientCmd::Close);
        let _ = self.rt.handle();
    }
}

impl RcsClient {
    fn from_session(
        rt: Runtime,
        mut session: ClientSession,
        callback: Box<dyn RcsClientCallback>,
    ) -> Arc<Self> {
        let info = FfiSessionInfo {
            can_switch_display: session.can_switch_display,
            can_scale: session.can_scale,
            can_power: session.can_power,
            host_name: session.ack.host_name.clone(),
            width: session.ack.width,
            height: session.ack.height,
            fps: session.ack.fps,
            video_codec: session.ack.video_codec.into(),
            route: session.route.into(),
        };

        let stats = Arc::new(Mutex::new(FfiClientStats {
            rtt_us: 0,
            video_frames_received: 0,
            video_frames_dropped: 0,
            audio_frames_received: 0,
            route: session.route.into(),
        }));
        let stats_clone = stats.clone();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let task = rt.spawn(async move {
            let mut stats_tick = tokio::time::interval(std::time::Duration::from_millis(500));
            let mut preview = Box::pin(session.receive_wallpaper());
            let mut awaiting_preview = true;
            loop {
                tokio::select! {
                    result = &mut preview, if awaiting_preview => {
                        awaiting_preview = false;
                        if let Ok(jpeg) = result {
                            callback.on_wallpaper(jpeg);
                        }
                    }
                    ev = session.next_event() => {
                        match ev {
                            Some(ClientEvent::VideoFrame(frame)) => {
                                callback.on_video_frame(FfiVideoFrame {
                                    codec: frame.codec.into(),
                                    is_keyframe: frame.is_keyframe,
                                    frame_id: frame.frame_id,
                                    timestamp_us: frame.timestamp_us,
                                    data: frame.data.to_vec(),
                                });
                            }
                            Some(ClientEvent::AudioFrame(frame)) => {
                                callback.on_audio_frame(FfiAudioFrame {
                                    codec: frame.codec.into(),
                                    frame_id: frame.frame_id,
                                    timestamp_us: frame.timestamp_us,
                                    data: frame.data.to_vec(),
                                });
                            }
                            Some(ClientEvent::ClipboardText(text)) => {
                                callback.on_clipboard_text(text);
                            }
                            Some(ClientEvent::Display(info)) => {
                                callback.on_display(FfiDisplayInfo {
                                    current: info.current.into(),
                                    original: info.original.into(),
                                    sizes: info.sizes.into_iter().map(Into::into).collect(),
                                    error: info.error,
                                });
                            }
                            Some(ClientEvent::Disconnected(reason)) => {
                                callback.on_disconnected(reason.coded());
                                break;
                            }
                            None => {
                                callback.on_disconnected(ConnectFailure::new(FailureKind::Interrupted, "session ended").coded());
                                break;
                            }
                        }
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(ClientCmd::Input(ev)) => {
                                let _ = session.send_input(ev).await;
                            }
                            Some(ClientCmd::RequestKeyFrame) => {
                                let _ = session.request_keyframe().await;
                            }
                            Some(ClientCmd::Clipboard(text)) => {
                                let _ = session.send_clipboard(text).await;
                            }
                            Some(ClientCmd::MaxHeight(height)) => {
                                let _ = session.set_max_height(height).await;
                            }
                            Some(ClientCmd::Power(action)) => {
                                let _ = session.power(action).await;
                            }
                            Some(ClientCmd::Resolution(wanted)) => {
                                let _ = session.set_resolution(wanted).await;
                            }
                            Some(ClientCmd::UpdateConfig { fps, bitrate_kbps, profile }) => {
                                let _ = session.update_config(fps, bitrate_kbps, profile).await;
                            }
                            Some(ClientCmd::Close) | None => {
                                session.shutdown().await;
                                break;
                            }
                        }
                    }
                    _ = stats_tick.tick() => {
                        let s = session.stats();
                        if let Ok(mut guard) = stats_clone.lock() {
                            guard.rtt_us = s.rtt_us;
                            guard.video_frames_received = s.video_frames_received;
                            guard.video_frames_dropped = s.video_frames_dropped;
                            guard.audio_frames_received = s.audio_frames_received;
                            guard.route = s.route.into();
                        }
                    }
                }
            }
        });

        Arc::new(Self {
            rt,
            info,
            cmd_tx,
            stats,
            task: Some(task),
        })
    }
}

/// A runtime that may also be dropped on one of its own threads, where tokio
/// panics instead of waiting. The app's callbacks can hold the last reference to a host.
struct HostRuntime(Option<Runtime>);

impl std::ops::Deref for HostRuntime {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        self.0.as_ref().expect("only taken on drop")
    }
}

impl Drop for HostRuntime {
    fn drop(&mut self) {
        if let (Some(rt), Ok(_)) = (self.0.take(), tokio::runtime::Handle::try_current()) {
            rt.shutdown_background();
        }
    }
}

#[derive(uniffi::Object)]
pub struct RcsHost {
    rt: HostRuntime,
    media_tx: HostMediaSender,
    local_port: u16,
    /// Takes whether the user stopped it.
    stop_tx: Mutex<Option<tokio::sync::oneshot::Sender<bool>>>,
    task: Option<JoinHandle<()>>,
}

impl RcsHost {
    fn end(&self, by_user: bool) {
        if let Ok(mut guard) = self.stop_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(by_user);
            }
        }
    }
}

impl Drop for RcsHost {
    fn drop(&mut self) {
        self.end(false);
        finish(&self.rt, self.task.take());
    }
}

#[uniffi::export]
impl RcsHost {
    #[uniffi::constructor]
    pub fn start(
        bind_addr: String,
        token: String,
        host_name: String,
        width: u32,
        height: u32,
        fps: u32,
        video_codec: FfiMediaCodec,
        callback: Box<dyn RcsHostCallback>,
    ) -> Result<Arc<Self>, RcsError> {
        Self::start_with_relay(
            bind_addr,
            token,
            host_name,
            width,
            height,
            fps,
            video_codec,
            None,
            String::new(),
            None,
            callback,
        )
    }

    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_relay(
        bind_addr: String,
        token: String,
        host_name: String,
        width: u32,
        height: u32,
        fps: u32,
        video_codec: FfiMediaCodec,
        relay_addr: Option<String>,
        relay_token: String,
        device_id: Option<String>,
        callback: Box<dyn RcsHostCallback>,
    ) -> Result<Arc<Self>, RcsError> {
        let addr: SocketAddr = bind_addr
            .parse()
            .map_err(|e| RcsError::InvalidArgument {
                msg: format!("invalid bind address '{bind_addr}': {e}"),
            })?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .map_err(|e| RcsError::Network { msg: e.to_string() })?;

        let mut server = rt
            .block_on(async {
                HostServer::bind(HostServerConfig {
                    bind_addr: addr,
                    token,
                    relay_token,
                    host_name,
                    width,
                    height,
                    fps,
                    video_codec: video_codec.into(),
                    audio_codec: Some(MediaCodec::PcmS16Le48kStereo),
                    relay_addr,
                    device_id,
                    platform: Some("macos".into()),
                })
            })
            .map_err(|e| RcsError::Network {
                msg: format!("{e:#}"),
            })?;

        let local_port = server
            .local_addr()
            .map(|a| a.port())
            .unwrap_or_else(|_| addr.port());
        let media_tx = server.media_sender();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();

        let task = rt.spawn(async move {
            loop {
                tokio::select! {
                    ev = server.next_event() => {
                        match ev {
                            Some(HostEvent::ClientConnected { peer_addr, client_name, profile }) => {
                                callback.on_client_connected(peer_addr.to_string(), client_name, profile.into());
                            }
                            Some(HostEvent::ClientDisconnected { peer_addr }) => {
                                callback.on_client_disconnected(peer_addr.to_string());
                            }
                            Some(HostEvent::Input(input)) => {
                                callback.on_input(input.into());
                            }
                            Some(HostEvent::RequestKeyFrame) => {
                                callback.on_request_keyframe();
                            }
                            Some(HostEvent::ClipboardText(text)) => {
                                callback.on_clipboard_text(text);
                            }
                            Some(HostEvent::Power(action)) => {
                                callback.on_power(match action {
                                    PowerAction::Sleep => FfiPowerAction::Sleep,
                                    PowerAction::Restart => FfiPowerAction::Restart,
                                });
                            }
                            Some(HostEvent::UpdateConfig { .. }) => {}
                            None => break,
                        }
                    }
                    by_user = &mut stop_rx => {
                        for input in server.release_held() {
                            callback.on_input(input.into());
                        }
                        if by_user == Ok(true) {
                            server.stop_sharing().await;
                        } else {
                            server.shutdown().await;
                        }
                        break;
                    }
                }
            }
        });

        Ok(Arc::new(Self {
            rt: HostRuntime(Some(rt)),
            media_tx,
            local_port,
            stop_tx: Mutex::new(Some(stop_tx)),
            task: Some(task),
        }))
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn client_count(&self) -> u32 {
        self.rt.block_on(self.media_tx.client_count()) as u32
    }

    /// Sets the highest video bitrate and lets slower connections use less.
    /// The encoder has to follow `video_bitrate_kbps`.
    pub fn set_max_video_bitrate_kbps(&self, kbps: u32) {
        self.media_tx.set_max_video_bitrate(kbps);
    }

    /// The bitrate the encoder should use now, or 0 before a maximum is set.
    pub fn video_bitrate_kbps(&self) -> u32 {
        self.rt
            .block_on(self.media_tx.video_bitrate_kbps())
            .unwrap_or(0)
    }

    /// The height to shrink the picture to now, or 0 for the original size.
    pub fn video_max_height(&self) -> u32 {
        self.rt.block_on(self.media_tx.video_max_height())
    }

    pub fn send_wallpaper(&self, peer_addr: String, jpeg: Vec<u8>) {
        if let Ok(peer) = peer_addr.parse() {
            let tx = self.media_tx.clone();
            self.rt.spawn(async move {
                let _ = tx.send_wallpaper(peer, &jpeg).await;
            });
        }
    }

    pub fn push_video_frame(
        &self,
        codec: FfiMediaCodec,
        is_keyframe: bool,
        timestamp_us: u64,
        data: Vec<u8>,
    ) {
        let tx = self.media_tx.clone();
        self.rt.spawn(async move {
            tx.send_video_frame(codec.into(), is_keyframe, timestamp_us, &data)
                .await;
        });
    }

    pub fn push_audio_frame(&self, codec: FfiMediaCodec, timestamp_us: u64, data: Vec<u8>) {
        self.media_tx.send_audio_frame(codec.into(), timestamp_us, data);
    }

    pub fn broadcast_clipboard(&self, text: String) {
        let tx = self.media_tx.clone();
        self.rt.spawn(async move {
            tx.broadcast_clipboard(text).await;
        });
    }

    pub fn stop(&self) {
        // Clients are told not to come back. Those of a host that is only released try to.
        self.end(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    struct Stages(std::sync::mpsc::Sender<FfiConnectStage>);
    impl RcsClientCallback for Stages {
        fn on_connect_stage(&self, stage: FfiConnectStage) {
            self.0.send(stage).unwrap();
        }
        fn on_wallpaper(&self, _: Vec<u8>) {}
        fn on_video_frame(&self, _: FfiVideoFrame) {}
        fn on_audio_frame(&self, _: FfiAudioFrame) {}
        fn on_display(&self, _: FfiDisplayInfo) {}
        fn on_clipboard_text(&self, _: String) {}
        fn on_disconnected(&self, _: String) {}
    }

    #[test]
    fn an_attempt_can_be_cancelled() {
        // Receives the packets and never answers.
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = silent.local_addr().unwrap().to_string();
        let cancel = ConnectCancel::new();
        let (tx, stages) = std::sync::mpsc::channel();
        let attempt = std::thread::spawn({
            let cancel = cancel.clone();
            move || {
                RcsClient::connect(addr, "t".into(), "c".into(), FfiStreamProfile::Office, cancel, Box::new(Stages(tx)))
            }
        });
        assert_eq!(stages.recv_timeout(Duration::from_secs(5)).unwrap(), FfiConnectStage::Direct);
        let asked = Instant::now();
        cancel.cancel();
        assert!(matches!(attempt.join().unwrap(), Err(RcsError::Closed)));
        assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    }

    struct Seen(std::sync::mpsc::Sender<String>);
    impl RcsHostCallback for Seen {
        fn on_power(&self, _: FfiPowerAction) {}
        fn on_client_connected(&self, _: String, _: String, _: FfiStreamProfile) {
            self.0.send("connected".into()).unwrap();
        }
        fn on_client_disconnected(&self, _: String) {
            self.0.send("disconnected".into()).unwrap();
        }
        fn on_input(&self, _: FfiInputEvent) {}
        fn on_request_keyframe(&self) {}
        fn on_clipboard_text(&self, _: String) {}
    }
    impl RcsClientCallback for Seen {
        fn on_connect_stage(&self, _: FfiConnectStage) {}
        fn on_wallpaper(&self, _: Vec<u8>) {}
        fn on_video_frame(&self, _: FfiVideoFrame) {}
        fn on_audio_frame(&self, _: FfiAudioFrame) {}
        fn on_display(&self, _: FfiDisplayInfo) {}
        fn on_clipboard_text(&self, _: String) {}
        fn on_disconnected(&self, reason: String) {
            self.0.send(reason).unwrap();
        }
    }

    /// The apps stop a session and release it at once.
    #[test]
    fn both_sides_say_goodbye() {
        let soon = Duration::from_secs(3);
        for (stop, expected) in [(true, "[hostStopped] "), (false, "[hostClosed] ")] {
            let (tx, host_saw) = std::sync::mpsc::channel();
            let host = RcsHost::start(
                "127.0.0.1:0".into(), "t".into(), "h".into(), 640, 480, 30, FfiMediaCodec::H264AnnexB, Box::new(Seen(tx)),
            )
            .unwrap();
            let addr = format!("127.0.0.1:{}", host.local_port());
            let connect = || {
                let (tx, client_saw) = std::sync::mpsc::channel();
                let profile = FfiStreamProfile::Office;
                let seen = Box::new(Seen(tx));
                let client = RcsClient::connect(addr.clone(), "t".into(), "c".into(), profile, ConnectCancel::new(), seen);
                (client.unwrap(), client_saw)
            };
            let (client, _) = connect();
            assert_eq!(host_saw.recv_timeout(soon).unwrap(), "connected");
            client.disconnect();
            drop(client);
            assert_eq!(host_saw.recv_timeout(soon).unwrap(), "disconnected");

            let (_client, client_saw) = connect();
            assert_eq!(host_saw.recv_timeout(soon).unwrap(), "connected");
            if stop {
                host.stop();
            }
            drop(host);
            let reason = client_saw.recv_timeout(soon).unwrap();
            assert!(reason.starts_with(expected), "{reason}");
        }
    }

    struct HoldsHost(Mutex<Option<Arc<RcsHost>>>, std::sync::mpsc::Sender<bool>);
    impl RcsHostCallback for Arc<HoldsHost> {
        fn on_power(&self, _: FfiPowerAction) {}
        fn on_client_connected(&self, _: String, _: String, _: FfiStreamProfile) {}
        fn on_client_disconnected(&self, _: String) {}
        fn on_input(&self, _: FfiInputEvent) {}
        fn on_request_keyframe(&self) {}
        fn on_clipboard_text(&self, _: String) {}
    }
    impl Drop for HoldsHost {
        fn drop(&mut self) {
            let host = self.0.lock().unwrap().take();
            let freed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(host)));
            let _ = self.1.send(freed.is_ok());
        }
    }

    /// The app's callback keeps the host alive, so stopping frees it on its own worker thread.
    #[test]
    fn a_host_can_be_freed_by_its_callback() {
        let (tx, freed) = std::sync::mpsc::channel();
        let holder = Arc::new(HoldsHost(Mutex::new(None), tx));
        let host = RcsHost::start(
            "127.0.0.1:0".into(), "t".into(), "h".into(), 640, 480, 30,
            FfiMediaCodec::H264AnnexB, Box::new(holder.clone()),
        )
        .unwrap();
        *holder.0.lock().unwrap() = Some(host.clone());
        drop(holder);
        let stop = host.stop_tx.lock().unwrap().take().unwrap();
        drop(host);
        stop.send(false).unwrap();
        assert!(freed.recv_timeout(Duration::from_secs(5)).unwrap());
    }
}

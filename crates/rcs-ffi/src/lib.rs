use rcs_net::{
    list_online_peers as net_list_online_peers, ClientEvent, ClientSession, ConnectionRoute,
    HostEvent, HostMediaSender, HostServer, HostServerConfig,
};
use rcs_protocol::{GamepadState, InputEvent, MediaCodec, MouseButton, PeerInfo, StreamProfile};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;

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

    pub fn allow_ssh(&self, enabled: bool) {
        rcs_net::session::allow_ssh(enabled);
    }

    pub fn ssh_connections(&self) -> u32 {
        rcs_net::session::ssh_connections()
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
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: FfiMediaCodec,
    pub route: FfiConnectionRoute,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiClientStats {
    pub rtt_us: u64,
    pub video_frames_received: u64,
    pub video_frames_dropped: u64,
    pub audio_frames_received: u64,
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

#[uniffi::export(callback_interface)]
pub trait RcsClientCallback: Send + Sync {
    fn on_wallpaper(&self, jpeg: Vec<u8>);
    fn on_video_frame(&self, frame: FfiVideoFrame);
    fn on_audio_frame(&self, frame: FfiAudioFrame);
    fn on_clipboard_text(&self, text: String);
    fn on_disconnected(&self, reason: String);
}

#[uniffi::export(callback_interface)]
pub trait RcsHostCallback: Send + Sync {
    fn on_client_connected(&self, peer_addr: String, client_name: String, profile: FfiStreamProfile);
    fn on_client_disconnected(&self, peer_addr: String);
    fn on_input(&self, event: FfiInputEvent);
    fn on_request_keyframe(&self);
    fn on_clipboard_text(&self, text: String);
}

#[derive(uniffi::Object)]
pub struct RcsClient {
    rt: Runtime,
    info: FfiSessionInfo,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<ClientCmd>,
    stats: Arc<Mutex<FfiClientStats>>,
}

enum ClientCmd {
    Input(InputEvent),
    RequestKeyFrame,
    Clipboard(String),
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

        let session = rt
            .block_on(ClientSession::connect(addr, token, client_name, profile.into()))
            .map_err(|e| RcsError::Network {
                msg: format!("{e:#}"),
            })?;

        Ok(Self::from_session(rt, session, callback))
    }

    #[uniffi::constructor]
    pub fn connect_via_relay(
        relay_addr: String,
        target_device_id: String,
        token: String,
        client_name: String,
        profile: FfiStreamProfile,
        force_relay: bool,
        callback: Box<dyn RcsClientCallback>,
    ) -> Result<Arc<Self>, RcsError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .map_err(|e| RcsError::Network { msg: e.to_string() })?;

        let session = rt
            .block_on(ClientSession::connect_via_relay(
                &relay_addr,
                target_device_id,
                token,
                client_name,
                profile.into(),
                force_relay,
            ))
            .map_err(|e| RcsError::Network {
                msg: format!("{e:#}"),
            })?;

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
        }));
        let stats_clone = stats.clone();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        rt.spawn(async move {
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
                            Some(ClientEvent::Disconnected(reason)) => {
                                callback.on_disconnected(reason);
                                break;
                            }
                            None => {
                                callback.on_disconnected("session ended".into());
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
                            Some(ClientCmd::UpdateConfig { fps, bitrate_kbps, profile }) => {
                                let _ = session.update_config(fps, bitrate_kbps, profile).await;
                            }
                            Some(ClientCmd::Close) | None => {
                                session.close();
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
        })
    }
}

#[derive(uniffi::Object)]
pub struct RcsHost {
    rt: Runtime,
    media_tx: HostMediaSender,
    local_port: u16,
    stop_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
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

        rt.spawn(async move {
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
                            Some(HostEvent::UpdateConfig { .. }) => {}
                            None => break,
                        }
                    }
                    _ = &mut stop_rx => {
                        server.close();
                        break;
                    }
                }
            }
        });

        Ok(Arc::new(Self {
            rt,
            media_tx,
            local_port,
            stop_tx: Mutex::new(Some(stop_tx)),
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
        if let Ok(mut guard) = self.stop_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }
}

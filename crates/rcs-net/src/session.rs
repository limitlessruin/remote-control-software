use crate::auth::Password;
use crate::failure::{
    ConnectFailure, FailureKind, CLOSE_BAD_LOGIN, CLOSE_HOST_STOPPED, CLOSE_LOCKED, CLOSE_LOGIN_TIMEOUT, CLOSE_NORMAL,
    CLOSE_STALLED, CLOSE_UNAUTHORIZED, CLOSE_VERSION,
};
use crate::feedback::{sequence_of, ArrivalRecorder};
use crate::fragment::{fragment_media_frame_default, FrameReassembler, ReassembledFrame};
use crate::input::{ClientInput, Held};
use crate::media_link::MediaLink;
use crate::opus::{AudioReceiver, Encoder, FRAME_BYTES};
use crate::relay_client::{
    detect_lan_addrs, read_relay_msg, resolve_socket_addr, spawn_host_relay_agent, write_relay_msg,
    HostRelayRegistration,
};
use crate::relay_socket::{canonical, make_client_socket, make_host_socket, RcsUdpSocket};
use crate::tools;
use crate::tls::{make_client_config, make_server_config, trust};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use quinn::{Connection, ConnectionError, Endpoint, EndpointConfig, RecvStream, SendStream, TokioRuntime};
use rcs_guard::{wait_text, Entry, Limiter, Place, Refusal, WaitingRoom};
use rcs_protocol::{
    ControlMessage, DisplayInfo, Hello, HelloAck, InputEvent, MediaCodec, MediaKind, RelayMessage, RelayRefusal,
    PowerAction, Resolution, StreamProfile, FEATURE_DISPLAY_SWITCH, FEATURE_POWER, FEATURE_RESOLUTION, FEATURE_SCALING, FEATURE_MEDIA_FEEDBACK, FEATURE_OPUS_AUDIO, PROTOCOL_VERSION,
};
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{debug, info, warn};

const MAX_CONTROL_MSG_BYTES: usize = 4 * 1024 * 1024;
/// Enough for every first message. Later ones may be long clipboard texts.
const MAX_LOGIN_BYTES: usize = 16 * 1024;
const MAX_WALLPAPER_BYTES: usize = 512 * 1024;
/// How often a client reports the arrival of media packets.
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(50);
/// The longest time to spend on telling the other side that a connection ends.
const GOODBYE: Duration = Duration::from_millis(300);

/// Head start for direct/LAN candidates before starting the relay attempt in parallel.
const DIRECT_HEAD_START: Duration = Duration::from_millis(300);
/// If relay wins while direct is almost ready, let direct take over.
const DIRECT_TIE_BREAK: Duration = Duration::from_millis(80);
/// Fallback wait for in-flight direct candidates if the relay handshake itself fails.
const DIRECT_FALLBACK_WAIT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionRoute {
    Direct,
    P2pHolePunched,
    PublicRelay,
}

impl ConnectionRoute {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "直连",
            Self::P2pHolePunched => "公网P2P",
            Self::PublicRelay => "公网中继",
        }
    }
}

pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

pub async fn write_control(send: &mut SendStream, msg: &ControlMessage) -> Result<()> {
    write_frame(send, &msg.to_bytes()?).await
}

pub(crate) async fn write_message(send: &mut SendStream, msg: &impl serde::Serialize) -> Result<()> {
    write_frame(send, &bincode::serialize(msg)?).await
}

pub(crate) async fn read_message<T: serde::de::DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    Ok(bincode::deserialize(&read_frame(recv).await?)?)
}

/// Where the device tools connect to: by device ID through the relay, or else directly.
pub struct ToolTarget<'a> {
    pub relay: &'a str,
    pub relay_token: &'a str,
    pub device: &'a str,
    pub address: &'a str,
    pub token: &'a str,
    pub force_relay: bool,
}

/// Opens a dedicated connection, never registered as a media, clipboard or input client.
/// Returns the host's answer to `request`.
pub(crate) async fn open_tool(
    target: &ToolTarget<'_>,
    request: impl FnOnce(String) -> ControlMessage,
) -> Result<(Connection, ConnectionRoute, ControlMessage, RecvStream, Password)> {
    let connect = async {
        if !target.device.is_empty() && !target.relay.is_empty() {
            ClientSession::relay_transport(
                target.relay,
                target.device.into(),
                target.relay_token.into(),
                target.force_relay,
                &|_| {},
            )
            .await
        } else {
            ClientSession::direct_transport(resolve_socket_addr(target.address).await?).await
        }
    };
    let (password, (_endpoint, _route_source, conn, route)) =
        Password::new_during(target.token, connect).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let proof = password.client_proof(&conn)?;
    write_control(&mut send, &request(proof)).await?;
    let answer = match read_control(&mut recv).await {
        Ok(answer) => answer,
        // Hosts close with 1 for a wrong password. Those that do not know the request drop the
        // connection, which closes it with 0.
        Err(err) => return Err(match conn.close_reason() {
            Some(ConnectionError::ApplicationClosed(close)) if close.error_code == CLOSE_UNAUTHORIZED.into() => {
                anyhow!("连接密码不正确，请确认两台设备的连接密码一致，并且 RCS 都已更新")
            }
            Some(ConnectionError::ApplicationClosed(close)) if close.reason.is_empty() => {
                anyhow!("远端 RCS 版本过旧，不支持此功能，请先更新远端的 RCS")
            }
            _ => err.context("远端没有回应"),
        }),
    };
    Ok((conn, route, answer, recv, password))
}

async fn write_frame(send: &mut SendStream, payload: &[u8]) -> Result<()> {
    let len = payload.len() as u32;
    send.write_all(&len.to_be_bytes()).await?;
    send.write_all(payload).await?;
    Ok(())
}

pub async fn read_control(recv: &mut RecvStream) -> Result<ControlMessage> {
    Ok(ControlMessage::from_bytes(&read_frame(recv).await?)?)
}

async fn read_frame(recv: &mut RecvStream) -> Result<Vec<u8>> {
    read_frame_up_to(recv, MAX_CONTROL_MSG_BYTES).await
}

async fn read_frame_up_to(recv: &mut RecvStream, max: usize) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max {
        return Err(anyhow!("invalid control frame length: {len}"));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(buf)
}

#[derive(Debug, Clone)]
pub struct HostServerConfig {
    pub bind_addr: SocketAddr,
    /// Protects this host. Never sent anywhere.
    pub token: String,
    /// Lets this host register at the relay.
    pub relay_token: String,
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: MediaCodec,
    pub audio_codec: Option<MediaCodec>,
    /// Optional public relay TCP address (e.g. "1.2.3.4:29600") for device discovery, P2P punch & relay fallback.
    pub relay_addr: Option<String>,
    /// Stable device ID reported to the relay server (e.g. "WIN-842915").
    pub device_id: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    ClientConnected {
        peer_addr: SocketAddr,
        client_name: String,
        profile: StreamProfile,
    },
    ClientDisconnected {
        peer_addr: SocketAddr,
    },
    Input(InputEvent),
    ClipboardText(String),
    RequestKeyFrame,
    Power(PowerAction),
    UpdateConfig {
        fps: u32,
        bitrate_kbps: u32,
        profile: StreamProfile,
    },
}

// Zero clears the client override. Keep the host and network ceilings independent.
fn requested_limit(kbps: u32) -> u32 {
    if kbps == 0 { u32::MAX } else { kbps.max(500) }
}

struct ActiveClient {
    requested_kbps: u32,
    /// The picture height it chose, and when.
    max_height: Option<(Instant, u32)>,
    /// The desktop size it chose, and when.
    resolution: Option<(Instant, Resolution)>,
    wants_display: bool,
    conn: Connection,
    control: Arc<ControlStream>,
    /// Set if the client reports arrivals. Other clients get media at a fixed bitrate.
    link: Option<MediaLink>,
    /// Gets Opus instead of PCM.
    opus: bool,
}

/// The control stream to one client, which several tasks write to.
struct ControlStream {
    conn: Connection,
    /// Held for a whole message, so messages never mix.
    stream: Mutex<SendStream>,
    /// The next text to send. A newer one replaces it, because only the latest is of use.
    clipboard: std::sync::Mutex<Option<Bytes>>,
    /// Ends the connection after this long without progress.
    stall: Duration,
}

impl ControlStream {
    async fn send(&self, message: &ControlMessage) -> Result<()> {
        let message = message.to_bytes()?;
        let mut stream = self.stream.lock().await;
        self.write(&mut stream, &message).await
    }

    /// Must not be cancelled, or later messages would continue inside this one. After a timeout,
    /// the connection is closed before anybody else gets the stream.
    async fn write(&self, stream: &mut SendStream, message: &[u8]) -> Result<()> {
        let len = (message.len() as u32).to_be_bytes();
        for mut rest in [&len[..], message] {
            while !rest.is_empty() {
                // Limits the time without progress, not the total, which may be long on slow links.
                let Ok(written) = tokio::time::timeout(self.stall, stream.write(rest)).await else {
                    self.conn.close(CLOSE_STALLED.into(), b"client stopped reading");
                    return Err(anyhow!("client stopped reading"));
                };
                rest = &rest[written?..];
            }
        }
        Ok(())
    }

    /// Does not wait. At most one text waits behind the one being sent.
    fn send_clipboard(self: &Arc<Self>, message: Bytes) {
        let waiting = self.clipboard.lock().unwrap().replace(message);
        if waiting.is_some() {
            return;
        }
        let control = self.clone();
        tokio::spawn(async move {
            let mut stream = control.stream.lock().await;
            let message = control.clipboard.lock().unwrap().take();
            if let Some(message) = message {
                if let Err(err) = control.write(&mut stream, &message).await {
                    debug!("clipboard not sent to {}: {err:#}", control.conn.remote_address());
                }
            }
        });
    }
}

/// Audio waiting to be encoded: codec, timestamp and data.
type AudioInput = (MediaCodec, u64, Vec<u8>);

/// Encodes and sends audio in the order it was captured, which Opus depends on.
async fn run_audio(mut input: mpsc::Receiver<AudioInput>, clients: Arc<RwLock<Vec<ActiveClient>>>) {
    let mut encoder: Option<Encoder> = None;
    let mut pending = Vec::new();
    let (mut frame_id, mut opus_id) = (0u32, 0u32);
    while let Some((codec, timestamp_us, data)) = input.recv().await {
        let clients = clients.read().await;
        let packets = |codec, id, data: &[u8]| {
            fragment_media_frame_default(MediaKind::Audio, codec, false, id, timestamp_us, data)
        };
        let has = |opus| clients.iter().any(|c| c.opus == opus);
        let encode = codec == MediaCodec::PcmS16Le48kStereo;
        if !encode || has(false) {
            frame_id = frame_id.wrapping_add(1);
            let packets = packets(codec, frame_id, &data);
            for client in clients.iter().filter(|c| !encode || !c.opus) {
                client.send(&packets, |link| link.push_audio(&packets));
            }
        }
        if !encode {
            continue;
        }
        if !has(true) {
            encoder = None;
            pending.clear();
            continue;
        }
        pending.extend_from_slice(&data);
        let whole = pending.len() / FRAME_BYTES * FRAME_BYTES;
        for pcm in pending.drain(..whole).as_slice().chunks_exact(FRAME_BYTES) {
            let Some(frame) = encoder.get_or_insert_with(Encoder::new).encode(pcm) else {
                continue;
            };
            opus_id = opus_id.wrapping_add(1);
            let packets = packets(MediaCodec::Opus48kStereo, opus_id, &frame);
            for client in clients.iter().filter(|c| c.opus) {
                client.send(&packets, |link| link.push_audio(&packets));
            }
        }
    }
}

impl ActiveClient {
    fn send(&self, packets: &[Bytes], push: impl Fn(&MediaLink)) {
        if let Some(link) = &self.link {
            push(link);
            return;
        }
        for pkt in packets {
            if let Err(err) = self.conn.send_datagram(pkt.clone()) {
                debug!("send_datagram error to {}: {err}", self.conn.remote_address());
                break;
            }
        }
    }
}

#[derive(Clone)]
pub struct HostMediaSender {
    clients: Arc<RwLock<Vec<ActiveClient>>>,
    video_frame_id: Arc<AtomicU32>,
    audio_tx: mpsc::Sender<AudioInput>,
    max_video_kbps: Arc<AtomicU32>,
    display: Arc<std::sync::Mutex<Option<DisplayInfo>>>,
}

impl HostMediaSender {
    /// Sets the highest video bitrate and turns bandwidth adaptation on for clients that
    /// connect from now on. The encoder has to follow [`Self::video_bitrate_kbps`].
    pub fn set_max_video_bitrate(&self, kbps: u32) {
        self.max_video_kbps.store(kbps, Ordering::Relaxed);
    }

    /// The bitrate the encoder should use now. All clients share one encoder, so the slowest
    /// connection decides, unless nothing is heard from it. None until a maximum has been set.
    pub async fn video_bitrate_kbps(&self) -> Option<u32> {
        let max = self.max_video_kbps.load(Ordering::Relaxed);
        let clients = self.clients.read().await;
        let links = || clients.iter().filter_map(|c| c.link.as_ref());
        let heard = links().filter(|l| l.is_heard()).filter_map(MediaLink::video_kbps).min();
        let slowest = heard.or_else(|| links().filter_map(MediaLink::video_kbps).min());
        let requested = clients.iter()
            .filter(|c| c.link.as_ref().is_none_or(MediaLink::is_heard) || heard.is_none())
            .map(|c| c.requested_kbps)
            .min()
            .unwrap_or(max);
        (max > 0).then(|| slowest.unwrap_or(max).min(max).min(requested))
    }

    /// The height to shrink the picture to, or 0 for the original size. All clients share one
    /// encoder, so the latest choice of those still connected counts.
    pub async fn video_max_height(&self) -> u32 {
        let clients = self.clients.read().await;
        clients.iter().filter_map(|c| c.max_height).max_by_key(|(at, _)| *at).map_or(0, |(_, height)| height)
    }

    /// The desktop size the latest choice of those still connected asks for. None if nobody chose.
    pub async fn resolution(&self) -> Option<Resolution> {
        let clients = self.clients.read().await;
        clients.iter().filter_map(|c| c.resolution).max_by_key(|(at, _)| *at).map(|(_, r)| r)
    }

    /// Tells the clients about the desktop size, now and when they connect. Lets them change it.
    pub async fn set_display(&self, info: DisplayInfo) {
        *self.display.lock().unwrap() = Some(info.clone());
        for client in self.clients.read().await.iter().filter(|c| c.wants_display) {
            let (control, info) = (client.control.clone(), info.clone());
            tokio::spawn(async move { control.send(&ControlMessage::Display(info)).await });
        }
    }

    // A separate stream keeps optional previews out of the control protocol.
    pub async fn send_wallpaper(&self, peer: SocketAddr, jpeg: &[u8]) -> Result<()> {
        if jpeg.is_empty() || jpeg.len() > MAX_WALLPAPER_BYTES {
            return Err(anyhow!("invalid wallpaper size"));
        }
        let conn = self.clients.read().await.iter()
            .find(|client| canonical(client.conn.remote_address()) == peer)
            .map(|client| client.conn.clone())
            .context("wallpaper recipient disconnected")?;
        let mut stream = conn.open_uni().await?;
        stream.write_all(b"RCS-WP1").await?;
        stream.write_all(jpeg).await?;
        stream.finish()?;
        Ok(())
    }

    pub async fn client_count(&self) -> usize {
        self.clients.read().await.len()
    }

    pub async fn send_video_frame(
        &self,
        codec: MediaCodec,
        is_keyframe: bool,
        timestamp_us: u64,
        data: &[u8],
    ) {
        let frame_id = self.video_frame_id.fetch_add(1, Ordering::Relaxed) + 1;
        let packets = fragment_media_frame_default(
            MediaKind::Video,
            codec,
            is_keyframe,
            frame_id,
            timestamp_us,
            data,
        );
        self.broadcast_datagrams(&packets, |link| link.push_video(&packets, is_keyframe)).await;
    }

    /// Queues captured audio. PCM is encoded for every client that can decode Opus. Call this
    /// in capture order. If the queue is half a second behind, the audio is left out.
    pub fn send_audio_frame(&self, codec: MediaCodec, timestamp_us: u64, data: Vec<u8>) {
        let _ = self.audio_tx.try_send((codec, timestamp_us, data));
    }

    /// Hands the text to every client's own sender, so none waits for another.
    pub async fn broadcast_clipboard(&self, text: String) {
        let message = match ControlMessage::ClipboardText(text).to_bytes() {
            // Clients drop the connection when a message is longer.
            Ok(message) if message.len() <= MAX_CONTROL_MSG_BYTES => Bytes::from(message),
            _ => return warn!("clipboard text is too long to send"),
        };
        for client in self.clients.read().await.iter() {
            client.control.send_clipboard(message.clone());
        }
    }

    async fn broadcast_datagrams(&self, packets: &[Bytes], push: impl Fn(&MediaLink)) {
        let clients = self.clients.read().await;
        if clients.is_empty() {
            return;
        }
        for client in clients.iter() {
            client.send(packets, &push);
        }
    }
}

pub struct HostServer {
    endpoint: Endpoint,
    local_addr: SocketAddr,
    media_sender: HostMediaSender,
    events_rx: mpsc::Receiver<HostEvent>,
    held: Held,
    relay_stop_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl HostServer {
    pub fn bind(config: HostServerConfig) -> Result<Self> {
        Self::bind_with(config, Limits::default())
    }

    fn bind_with(config: HostServerConfig, limits: Limits) -> Result<Self> {
        let server_config = make_server_config()?;
        let password = Password::new(&config.token);
        // IPv6 may make the port reachable from the whole internet.
        let relay = config.relay_addr.as_deref().unwrap_or_default();
        let udp_sock: Arc<RcsUdpSocket> = make_host_socket(config.bind_addr, relay, password.is_private())
            .with_context(|| format!("bind UDP host socket on {}", config.bind_addr))?;
        let udp_local = udp_sock.local_addr_direct()?;
        let actual_port = udp_local.port();

        let endpoint = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            Some(server_config),
            udp_sock.clone(),
            Arc::new(TokioRuntime),
        )
        .context("create Quinn host endpoint on RcsUdpSocket")?;

        let relay_stop_tx = if let Some(relay_addr) = config
            .relay_addr
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
            let device_id = config
                .device_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| config.host_name.clone());
            let platform = config
                .platform
                .clone()
                .unwrap_or_else(|| std::env::consts::OS.to_string());
            spawn_host_relay_agent(
                HostRelayRegistration {
                    relay_addr: relay_addr.to_string(),
                    token: config.relay_token.clone(),
                    device_id,
                    host_name: config.host_name.clone(),
                    platform,
                    quic_port: actual_port,
                },
                udp_sock.clone(),
                stop_rx,
            );
            Some(stop_tx)
        } else {
            None
        };

        let clients: Arc<RwLock<Vec<ActiveClient>>> = Arc::new(RwLock::new(Vec::new()));
        let (events_tx, events_rx) = mpsc::channel(512);

        let (audio_tx, audio_rx) = mpsc::channel(50);
        tokio::spawn(run_audio(audio_rx, clients.clone()));
        let media_sender = HostMediaSender {
            clients: clients.clone(),
            video_frame_id: Arc::new(AtomicU32::new(0)),
            audio_tx,
            max_video_kbps: Arc::new(AtomicU32::new(0)),
            display: Arc::default(),
        };
        let max_video_kbps = media_sender.max_video_kbps.clone();

        let held = Held::default();
        let gate = Arc::new(Gate { password, limits, socket: udp_sock, held: held.clone(), display: media_sender.display.clone() });
        let accept_endpoint = endpoint.clone();
        let local_addr = udp_local;
        tokio::spawn(async move {
            info!("QUIC host listening on {}", config.bind_addr);
            while let Some(incoming) = accept_endpoint.accept().await {
                let source = gate.socket.source_ip(incoming.remote_address());
                let place = match gate.limits.waiting.enter(source, incoming.remote_address_validated()) {
                    Entry::Enter(place) => place,
                    Entry::ProveAddress => {
                        let _ = incoming.retry();
                        continue;
                    }
                    Entry::Full => {
                        debug!("too many connections without login, refused {source}");
                        incoming.refuse();
                        continue;
                    }
                };
                let cfg = config.clone();
                let gate = gate.clone();
                let clients_ref = clients.clone();
                let ev_tx = events_tx.clone();
                let max_kbps = max_video_kbps.clone();
                tokio::spawn(async move {
                    if let Err(err) =
                        handle_incoming(incoming, place, cfg, gate, clients_ref, ev_tx, max_kbps).await
                    {
                        warn!("client session ended with error: {err:#}");
                    }
                });
            }
        });

        Ok(Self {
            endpoint,
            local_addr,
            media_sender,
            events_rx,
            held,
            relay_stop_tx: std::sync::Mutex::new(relay_stop_tx),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.local_addr)
    }

    pub fn media_sender(&self) -> HostMediaSender {
        self.media_sender.clone()
    }

    pub async fn next_event(&mut self) -> Option<HostEvent> {
        self.events_rx.recv().await
    }

    /// Releases for everything the clients still hold down. Inject them when you stop handling
    /// events, because those of the closed connections are not seen then.
    pub fn release_held(&self) -> Vec<InputEvent> {
        self.held.release_all()
    }

    /// Clients take this for a restart and try to come back. See [`Self::stop_sharing`].
    pub fn close(&self) {
        self.close_with(CLOSE_NORMAL, "host shutdown");
    }

    fn close_with(&self, code: u32, reason: &str) {
        if let Ok(mut guard) = self.relay_stop_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
        self.endpoint.close(code.into(), reason.as_bytes());
    }

    /// Like [`Self::close`], and waits until the clients have been told. Use it before the runtime
    /// ends, because they would otherwise only notice after 15 seconds.
    pub async fn shutdown(&self) {
        self.close();
        self.say_goodbye().await;
    }

    /// Like [`Self::shutdown`], and tells the clients that the user ended it, so they do not try to
    /// come back.
    pub async fn stop_sharing(&self) {
        self.close_with(CLOSE_HOST_STOPPED, "host stopped sharing");
        self.say_goodbye().await;
    }

    async fn say_goodbye(&self) {
        let _ = tokio::time::timeout(GOODBYE, self.endpoint.wait_idle()).await;
    }
}

/// What every way into the host has to pass.
struct Gate {
    password: Password,
    limits: Limits,
    socket: Arc<RcsUdpSocket>,
    held: Held,
    /// What `HostMediaSender::set_display` was last given.
    display: Arc<std::sync::Mutex<Option<DisplayInfo>>>,
}

struct Limits {
    limiter: Limiter,
    waiting: WaitingRoom,
    /// From the first packet of a connection until its password has been accepted.
    login: Duration,
    /// How long a client may leave the control stream unread.
    stall: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            limiter: Limiter::default(),
            waiting: WaitingRoom::default(),
            login: Duration::from_secs(10),
            stall: Duration::from_secs(30),
        }
    }
}

/// Why a client may not enter: what the connection is closed with, and what the client is told.
struct Denied {
    code: u32,
    reason: String,
}

impl Gate {
    fn admit(&self, conn: &Connection, version: u32, proof: &str) -> Result<(), Denied> {
        // Says nothing about the password, so it does not count as a guess.
        if version != PROTOCOL_VERSION {
            return Err(Denied { code: CLOSE_VERSION, reason: "两端 RCS 版本不兼容，请都更新到最新版".into() });
        }
        let source = self.socket.source_ip(conn.remote_address());
        self.limits.limiter.attempt(source, || self.password.accepts_client(conn, proof)).map_err(|refusal| match refusal {
            // Older apps look for this text.
            Refusal::WrongPassword => {
                Denied { code: CLOSE_UNAUTHORIZED, reason: "invalid protocol version or token".into() }
            }
            Refusal::Locked(wait) => Denied { code: CLOSE_LOCKED, reason: locked_message(wait) },
        })
    }
}

fn locked_message(wait: Duration) -> String {
    format!("连接密码错误次数过多，请在 {}后再试", wait_text(wait))
}

/// Ends the stream and waits a little until the client has all of it. Closing the connection
/// earlier could lose the answer.
async fn finish_answer(send: &mut SendStream) -> Result<()> {
    send.finish()?;
    let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
    Ok(())
}

/// A client that proved the password.
enum Login {
    Session { hello: Hello, features: u32, send: SendStream, recv: RecvStream },
    Tools,
}

/// Reads the first message and answers it. Returns `None` if there is nothing more to do.
async fn login(conn: &Connection, config: &HostServerConfig, gate: &Gate) -> Result<Option<Login>> {
    let password = &gate.password;
    let peer_addr = canonical(conn.remote_address());
    let (mut send, mut recv) = conn.accept_bi().await.context("accept control stream")?;
    let first = match read_frame_up_to(&mut recv, MAX_LOGIN_BYTES).await {
        Ok(first) => first,
        Err(err) => {
            conn.close(CLOSE_BAD_LOGIN.into(), b"invalid first message");
            return Err(err.context("read Hello"));
        }
    };
    let (first, features) = ControlMessage::from_bytes_with_features(&first)?;
    let hello = match first {
        // From versions whose tools needed an SSH server.
        ControlMessage::OpenSsh { .. } => {
            let answer = Err("两端 RCS 版本不一致，请更新本机的 RCS".into());
            write_control(&mut send, &ControlMessage::SshReady(answer)).await?;
            finish_answer(&mut send).await?;
            return Ok(None);
        }
        ControlMessage::OpenTools { protocol_version, token } => {
            if let Err(Denied { code, reason }) = gate.admit(conn, protocol_version, &token) {
                // Clients have their own text for a wrong password.
                if code != CLOSE_UNAUTHORIZED {
                    write_control(&mut send, &ControlMessage::ToolsReady(Err(reason.clone()))).await?;
                    finish_answer(&mut send).await?;
                }
                conn.close(code.into(), reason.as_bytes());
                return Err(anyhow!("rejected tool connection from {peer_addr}: {reason}"));
            }
            let refusal = tools::refusal(password);
            let answer = refusal.map_or(Ok(()), |reason| Err(reason.into()));
            write_control(&mut send, &ControlMessage::ToolsReady(answer)).await?;
            write_message(&mut send, &password.host_proof(conn)?).await?;
            if refusal.is_some() {
                finish_answer(&mut send).await?;
                return Ok(None);
            }
            send.finish()?;
            return Ok(Some(Login::Tools));
        }
        ControlMessage::Hello(h) => h,
        other => {
            return Err(anyhow!("expected Hello, got {other:?}"));
        }
    };

    if let Err(Denied { code, reason }) = gate.admit(conn, hello.protocol_version, &hello.token) {
        let ack = HelloAck {
            accepted: false,
            reason: Some(reason.clone()),
            host_name: config.host_name.clone(),
            width: config.width,
            height: config.height,
            fps: config.fps,
            video_codec: config.video_codec,
            audio_codec: config.audio_codec,
        };
        let _ = write_control(&mut send, &ControlMessage::HelloAck(ack)).await;
        let _ = finish_answer(&mut send).await;
        conn.close(code.into(), reason.as_bytes());
        return Err(anyhow!("rejected client {peer_addr}: {reason}"));
    }

    let opus = features & FEATURE_OPUS_AUDIO != 0;
    let ack = HelloAck {
        accepted: true,
        // Older clients only read this when they were rejected.
        reason: password.host_proof(conn)?,
        host_name: config.host_name.clone(),
        width: config.width,
        height: config.height,
        fps: config.fps,
        video_codec: config.video_codec,
        audio_codec: config.audio_codec.map(|c| if opus { MediaCodec::Opus48kStereo } else { c }),
    };
    let reply = ControlMessage::HelloAck(ack)
        .to_bytes_with_features(features & (FEATURE_DISPLAY_SWITCH | FEATURE_SCALING | FEATURE_POWER))?;
    write_frame(&mut send, &reply)
        .await
        .context("send HelloAck")?;
    Ok(Some(Login::Session { hello, features, send, recv }))
}

async fn handle_incoming(
    incoming: quinn::Incoming,
    place: Place,
    config: HostServerConfig,
    gate: Arc<Gate>,
    clients: Arc<RwLock<Vec<ActiveClient>>>,
    events_tx: mpsc::Sender<HostEvent>,
    max_video_kbps: Arc<AtomicU32>,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + gate.limits.login;
    let conn = tokio::time::timeout_at(deadline, incoming.into_future())
        .await
        .context("QUIC handshake timed out")?
        .context("accept QUIC connection")?;
    let peer_addr = canonical(conn.remote_address());
    let Ok(login) = tokio::time::timeout_at(deadline, login(&conn, &config, &gate)).await else {
        conn.close(CLOSE_LOGIN_TIMEOUT.into(), b"login timed out");
        return Err(anyhow!("{peer_addr} did not log in in time"));
    };
    let Some(login) = login? else { return Ok(()) };
    drop(place);
    trust(&conn);
    gate.socket.start_direct_upgrade(peer_addr, conn.clone());
    let (hello, features, send, mut recv) = match login {
        Login::Tools => {
            info!("Device tools opened by {peer_addr}");
            tools::serve(&conn).await;
            return Ok(());
        }
        Login::Session { hello, features, send, recv } => (hello, features, send, recv),
    };

    let opus = features & FEATURE_OPUS_AUDIO != 0;
    let control = Arc::new(ControlStream {
        conn: conn.clone(),
        stream: Mutex::new(send),
        clipboard: std::sync::Mutex::new(None),
        stall: gate.limits.stall,
    });
    let conn_id = conn.stable_id();
    let adaptive = features & FEATURE_MEDIA_FEEDBACK != 0 && max_video_kbps.load(Ordering::Relaxed) > 0;
    let link = adaptive.then(|| {
        let ev_tx = events_tx.clone();
        let waiting = Arc::new(AtomicBool::new(false));
        MediaLink::spawn(conn.clone(), max_video_kbps, opus, move || {
            // One request in line is enough for all that come meanwhile.
            if waiting.swap(true, Ordering::AcqRel) {
                return;
            }
            let (ev_tx, waiting) = (ev_tx.clone(), waiting.clone());
            tokio::spawn(async move {
                let permit = ev_tx.reserve().await;
                waiting.store(false, Ordering::Release);
                if let Ok(permit) = permit {
                    permit.send(HostEvent::RequestKeyFrame);
                }
            });
        })
    });
    clients.write().await.push(ActiveClient {
        requested_kbps: requested_limit(hello.preferred_bitrate_kbps),
        max_height: None,
        resolution: None,
        wants_display: features & FEATURE_RESOLUTION != 0,
        conn: conn.clone(),
        control: control.clone(),
        link,
        opus,
    });

    let display = gate.display.lock().unwrap().clone();
    if let Some(display) = display.filter(|_| features & FEATURE_RESOLUTION != 0) {
        control.send(&ControlMessage::Display(display)).await?;
    }

    info!("Client {} ({}) connected", hello.client_name, peer_addr);
    let _ = events_tx
        .send(HostEvent::ClientConnected {
            peer_addr,
            client_name: hello.client_name,
            profile: hello.profile,
        })
        .await;
    let _ = events_tx.send(HostEvent::RequestKeyFrame).await;

    let mut inputs = ClientInput::new(conn_id, events_tx.clone(), gate.held.clone());
    loop {
        let message = read_control(&mut recv).await;
        // Clients send a ping every second, so no motion waits for longer.
        inputs.try_flush();
        match message {
            Ok(ControlMessage::Input(input)) => {
                if inputs.push(input).await.is_err() {
                    break;
                }
            }
            Ok(ControlMessage::ClipboardText(text)) => {
                let _ = events_tx.send(HostEvent::ClipboardText(text)).await;
            }
            Ok(ControlMessage::RequestKeyFrame) => {
                let _ = events_tx.send(HostEvent::RequestKeyFrame).await;
            }
            Ok(ControlMessage::Ping {
                seq,
                client_time_us,
            }) => {
                let pong = ControlMessage::Pong {
                    seq,
                    client_time_us,
                    server_time_us: now_micros(),
                };
                if control.send(&pong).await.is_err() {
                    break;
                }
            }
            Ok(ControlMessage::SetMaxHeight(height)) => {
                let height = if height == 0 { 0 } else { height.clamp(360, 4320) };
                if let Some(active) = clients.write().await.iter_mut()
                    .find(|c| c.conn.stable_id() == conn_id)
                {
                    active.max_height = Some((Instant::now(), height));
                }
            }
            Ok(ControlMessage::Power(action)) => {
                let _ = events_tx.send(HostEvent::Power(action)).await;
            }
            Ok(ControlMessage::SetResolution(wanted)) => {
                if let Some(active) = clients.write().await.iter_mut()
                    .find(|c| c.conn.stable_id() == conn_id)
                {
                    active.resolution = Some((Instant::now(), wanted));
                }
            }
            Ok(ControlMessage::UpdateConfig {
                fps,
                bitrate_kbps,
                profile,
            }) => {
                if let Some(active) = clients.write().await.iter_mut()
                    .find(|c| c.conn.stable_id() == conn_id)
                {
                    active.requested_kbps = requested_limit(bitrate_kbps);
                }
                let _ = events_tx
                    .send(HostEvent::UpdateConfig {
                        fps,
                        bitrate_kbps,
                        profile,
                    })
                    .await;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    clients
        .write()
        .await
        .retain(|c| c.conn.stable_id() != conn_id);
    let _ = inputs.finish().await;
    let _ = events_tx
        .send(HostEvent::ClientDisconnected { peer_addr })
        .await;
    info!("Client {} disconnected", peer_addr);
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ClientStats {
    pub rtt_us: u64,
    pub video_frames_received: u64,
    pub video_frames_dropped: u64,
    pub audio_frames_received: u64,
    pub route: ConnectionRoute,
}

impl Default for ClientStats {
    fn default() -> Self {
        Self {
            rtt_us: 0,
            video_frames_received: 0,
            video_frames_dropped: 0,
            audio_frames_received: 0,
            route: ConnectionRoute::Direct,
        }
    }
}

#[derive(Debug)]
pub enum ClientEvent {
    VideoFrame(ReassembledFrame),
    AudioFrame(ReassembledFrame),
    ClipboardText(String),
    /// The host lets this client choose the desktop size. Comes again after every change.
    Display(DisplayInfo),
    Disconnected(ConnectFailure),
}

/// What a connection attempt is doing, reported as it happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectStage {
    /// Asking the relay server for the device.
    FindingDevice,
    /// Trying the device's own addresses.
    Direct,
    /// Going through the public relay.
    Relay,
    /// The transport is up; waiting for the host to accept.
    Handshake,
}

type OnStage<'a> = &'a (dyn Fn(ConnectStage) + Send + Sync);

pub struct ClientSession {
    endpoint: Endpoint,
    conn: Connection,
    control_tx: Arc<Mutex<SendStream>>,
    pub ack: HelloAck,
    pub can_switch_display: bool,
    /// Whether [`Self::set_max_height`] has an effect.
    pub can_scale: bool,
    /// Whether [`Self::power`] may be used.
    pub can_power: bool,
    pub route: ConnectionRoute,
    route_source: Option<(Arc<RcsUdpSocket>, SocketAddr)>,
    rtt_us: Arc<AtomicU64>,
    video_rx_count: Arc<AtomicU64>,
    video_drop_count: Arc<AtomicU64>,
    audio_rx_count: Arc<AtomicU64>,
    events_rx: mpsc::Receiver<ClientEvent>,
}

impl ClientSession {
    pub fn receive_wallpaper(&self) -> impl std::future::Future<Output = Result<Vec<u8>>> + Send + 'static {
        let conn = self.conn.clone();
        async move {
            let mut stream = conn.accept_uni().await?;
            let mut header = [0; 7];
            stream.read_exact(&mut header).await?;
            if &header != b"RCS-WP1" {
                return Err(anyhow!("unknown preview format"));
            }
            Ok(stream.read_to_end(MAX_WALLPAPER_BYTES).await?)
        }
    }

    /// Connects directly to a known host `SocketAddr` (LAN / Tailscale / Port-forwarded public IP).
    pub async fn connect(
        server_addr: SocketAddr,
        token: String,
        client_name: String,
        profile: StreamProfile,
    ) -> Result<Self> {
        Self::connect_observed(server_addr, token, client_name, profile, &|_| {}).await
    }

    /// Like [`Self::connect`]. Dropping the future abandons the attempt.
    pub async fn connect_observed(
        server_addr: SocketAddr,
        token: String,
        client_name: String,
        profile: StreamProfile,
        on_stage: OnStage<'_>,
    ) -> Result<Self> {
        on_stage(ConnectStage::Direct);
        let (password, (endpoint, route_source, conn, route)) =
            Password::new_during(&token, Self::direct_transport(server_addr)).await?;
        on_stage(ConnectStage::Handshake);
        Self::finish_handshake(endpoint, route_source, conn, route, password, client_name, profile).await
    }

    async fn direct_transport(
        server_addr: SocketAddr,
    ) -> Result<(Endpoint, Option<(Arc<RcsUdpSocket>, SocketAddr)>, Connection, ConnectionRoute)> {
        let udp_sock = make_client_socket("")?;
        let mut endpoint = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            None,
            udp_sock,
            Arc::new(TokioRuntime),
        )?;
        endpoint.set_default_client_config(make_client_config()?);

        let conn = endpoint
            .connect(server_addr, "rcs.local")
            .context("start QUIC connect")?
            .await
            .with_context(|| format!("connect to host {server_addr}"))?;

        Ok((endpoint, None, conn, ConnectionRoute::Direct))
    }

    /// Connects to a remote host by `target_device_id` via a public `rcs-relay` server:
    /// 1. Probes our external NAT UDP port via STUN
    /// 2. Coordinates NAT hole-punching + LAN direct candidates first (zero relay traffic, lowest latency)
    /// 3. Automatically falls back to encrypted QUIC-over-UDP relay forwarding if P2P cannot penetrate NAT
    pub async fn connect_via_relay(
        relay_addr: &str,
        relay_token: String,
        target_device_id: String,
        token: String,
        client_name: String,
        profile: StreamProfile,
        force_relay: bool,
    ) -> Result<Self> {
        Self::connect_via_relay_observed(
            relay_addr, relay_token, target_device_id, token, client_name, profile, force_relay, &|_| {},
        )
        .await
    }

    /// Like [`Self::connect_via_relay`]. Dropping the future abandons the attempt.
    pub async fn connect_via_relay_observed(
        relay_addr: &str,
        relay_token: String,
        target_device_id: String,
        token: String,
        client_name: String,
        profile: StreamProfile,
        force_relay: bool,
        on_stage: OnStage<'_>,
    ) -> Result<Self> {
        let connect = Self::relay_transport(relay_addr, target_device_id, relay_token, force_relay, on_stage);
        let (password, (endpoint, route_source, conn, route)) = Password::new_during(&token, connect).await?;
        on_stage(ConnectStage::Handshake);
        Self::finish_handshake(endpoint, route_source, conn, route, password, client_name, profile).await
    }

    async fn relay_transport(
        relay_addr: &str,
        target_device_id: String,
        relay_token: String,
        force_relay: bool,
        on_stage: OnStage<'_>,
    ) -> Result<(Endpoint, Option<(Arc<RcsUdpSocket>, SocketAddr)>, Connection, ConnectionRoute)> {
        on_stage(ConnectStage::FindingDevice);
        let tcp_addr = resolve_socket_addr(relay_addr).await?;
        let udp_sock = make_client_socket(relay_addr)?;
        let local_port = udp_sock.local_addr_direct()?.port();
        let client_lan_addrs = if force_relay { Vec::new() } else { detect_lan_addrs(local_port, relay_addr, udp_sock.has_v6()) };

        let mut endpoint = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            None,
            udp_sock.clone(),
            Arc::new(TokioRuntime),
        )?;
        endpoint.set_default_client_config(make_client_config()?);

        // NAT discovery and TCP setup are independent. Fail fast on a TCP error.
        let guessed_udp = SocketAddr::new(tcp_addr.ip(), tcp_addr.port().saturating_add(1));
        let (mut stream, client_public_addr) = tokio::try_join!(
            async {
                tokio::time::timeout(Duration::from_secs(6), crate::relay_client::connect_tcp(tcp_addr, relay_addr))
                    .await
                    .context("connect to public relay server timed out")?
                    .map_err(anyhow::Error::from)
            },
            async {
                if force_relay {
                    return Ok(None);
                }
                // Cap guessed-port STUN so a non-standard relay UDP port cannot stall fast connect.
                let addr = tokio::time::timeout(
                    Duration::from_millis(750),
                    udp_sock.probe_public_addr(guessed_udp),
                )
                .await
                .ok()
                .and_then(Result::ok);
                Ok(addr.map(|a| a.to_string()))
            }
        )?;
        let _ = stream.set_nodelay(true);

        write_relay_msg(
            &mut stream,
            &RelayMessage::RequestConnect {
                token: relay_token,
                target_device_id: target_device_id.clone(),
                client_public_addr,
                client_lan_addrs,
            },
        )
        .await?;

        let offer = tokio::time::timeout(Duration::from_secs(6), read_relay_msg(&mut stream))
            .await
            .context("timed out waiting for relay ConnectOffer")??;

        let (session_id, host_public_addr, host_lan_addrs, relay_udp_port) = match offer {
            RelayMessage::ConnectOffer {
                accepted: true,
                session_id,
                host_public_addr,
                host_lan_addrs,
                relay_udp_port,
                ..
            } => (session_id, host_public_addr, host_lan_addrs, relay_udp_port),
            RelayMessage::ConnectOffer {
                accepted: false,
                reason,
                ..
            } => {
                let refusal = RelayRefusal::from(reason.as_deref().unwrap_or("unknown"));
                let kind = match refusal {
                    RelayRefusal::WrongToken => FailureKind::WrongRelayPassword,
                    RelayRefusal::LockedOut(_) => FailureKind::LockedOut,
                    RelayRefusal::Offline { .. } => FailureKind::Offline,
                    RelayRefusal::Busy => FailureKind::Interrupted,
                    RelayRefusal::Other(_) => FailureKind::Unknown,
                };
                let message = format!("relay rejected connection to '{target_device_id}': {refusal}");
                return Err(ConnectFailure::new(kind, message).into());
            }
            other => return Err(anyhow!("unexpected relay response: {other:?}")),
        };
        drop(stream);

        let relay_udp_addr = SocketAddr::new(tcp_addr.ip(), relay_udp_port);

        let mut candidates: Vec<(SocketAddr, ConnectionRoute)> = Vec::new();
        if !force_relay {
            for s in &host_lan_addrs {
                if let Ok(sa) = s.parse::<SocketAddr>() {
                    if sa.is_ipv4() {
                        candidates.push((sa, ConnectionRoute::Direct));
                    } else if udp_sock.has_v6() {
                        candidates.push((sa, ConnectionRoute::P2pHolePunched));
                    }
                }
            }
            if let Some(pub_s) = &host_public_addr {
                if let Ok(sa) = pub_s.parse::<SocketAddr>() {
                    if (sa.is_ipv4() || udp_sock.has_v6())
                        && !candidates.iter().any(|(a, _)| *a == sa)
                    {
                        candidates.push((sa, ConnectionRoute::P2pHolePunched));
                    }
                }
            }
        }

        // Step 2: Give direct/LAN candidates a short head start, then race relay in parallel.
        if !force_relay && !candidates.is_empty() {
            let raw_addrs: Vec<SocketAddr> = candidates.iter().map(|(a, _)| *a).collect();
            info!(
                "Session {session_id}: attempting P2P/LAN hole punch to {:?}",
                raw_addrs
            );
            let punch_sock = udp_sock.clone();
            let punch_targets = raw_addrs.clone();
            let punch_handle = tokio::spawn(async move {
                punch_sock.send_punch_burst(&punch_targets, session_id).await;
            });

            on_stage(ConnectStage::Direct);
            let (mut direct_rx, direct_handles) = start_direct_race(&endpoint, &candidates);
            let mut direct_done = false;

            match tokio::time::timeout(DIRECT_HEAD_START, direct_rx.recv()).await {
                Ok(Some((conn, route))) => {
                    punch_handle.abort();
                    cleanup_direct_race(direct_handles, direct_rx);
                    info!("Session {session_id}: connected directly via {}", route.label());
                    return Ok((endpoint, None, conn, route));
                }
                Ok(None) => direct_done = true,
                Err(_) => {}
            }

            // Head start elapsed without a direct winner: start relay while direct continues.
            on_stage(ConnectStage::Relay);
            let vaddr = udp_sock.register_relay_route_with_candidates(
                session_id,
                relay_udp_addr,
                &candidates,
            );
            let reg_sock = udp_sock.clone();
            tokio::spawn(async move {
                reg_sock.send_relay_reg(session_id, relay_udp_addr).await;
            });
            let relay_connect = endpoint
                .connect(vaddr, "rcs.local")
                .context("start relayed QUIC connect")?;
            let relay_fut = tokio::time::timeout(Duration::from_secs(8), relay_connect);
            tokio::pin!(relay_fut);

            loop {
                tokio::select! {
                    biased;
                    direct = direct_rx.recv(), if !direct_done => match direct {
                        Some((conn, route)) => {
                            punch_handle.abort();
                            cleanup_direct_race(direct_handles, direct_rx);
                            info!("Session {session_id}: connected directly via {}", route.label());
                            return Ok((endpoint, None, conn, route));
                        }
                        None => direct_done = true,
                    },
                    relay_res = &mut relay_fut => {
                        match relay_res {
                            Ok(Ok(relay_conn)) => {
                                // Direct wins if it is ready at about the same time as relay.
                                if !direct_done {
                                    if let Ok(Some((direct_conn, direct_route))) =
                                        tokio::time::timeout(DIRECT_TIE_BREAK, direct_rx.recv()).await
                                    {
                                        relay_conn.close(0u32.into(), b"prefer direct");
                                        punch_handle.abort();
                                        cleanup_direct_race(direct_handles, direct_rx);
                                        info!(
                                            "Session {session_id}: direct won tie-break via {}",
                                            direct_route.label()
                                        );
                                        return Ok((endpoint, None, direct_conn, direct_route));
                                    }
                                }
                                punch_handle.abort();
                                cleanup_direct_race(direct_handles, direct_rx);
                                udp_sock.start_direct_upgrade(vaddr, relay_conn.clone());
                                info!(
                                    "Session {session_id}: connected via public UDP relay ({relay_udp_addr})"
                                );
                                return Ok((
                                    endpoint,
                                    Some((udp_sock, vaddr)),
                                    relay_conn,
                                    ConnectionRoute::PublicRelay,
                                ));
                            }
                            relay_err => {
                                // Relay failed; let still-running direct candidates finish briefly.
                                if !direct_done {
                                    if let Ok(Some((direct_conn, direct_route))) =
                                        tokio::time::timeout(DIRECT_FALLBACK_WAIT, direct_rx.recv()).await
                                    {
                                        punch_handle.abort();
                                        cleanup_direct_race(direct_handles, direct_rx);
                                        info!(
                                            "Session {session_id}: connected directly via {} after relay error",
                                            direct_route.label()
                                        );
                                        return Ok((endpoint, None, direct_conn, direct_route));
                                    }
                                }
                                punch_handle.abort();
                                cleanup_direct_race(direct_handles, direct_rx);
                                relay_err
                                    .with_context(|| {
                                        format!(
                                            "中继握手超时，信令已连通，请检查双方到 {relay_udp_addr} 的 UDP 路由"
                                        )
                                    })?
                                    .context("relayed QUIC handshake failed")?;
                                unreachable!()
                            }
                        }
                    }
                }
            }
        }

        // Step 3: Encrypted QUIC-over-UDP relay only (force_relay or no direct candidates)
        on_stage(ConnectStage::Relay);
        let vaddr = udp_sock.register_relay_route(session_id, relay_udp_addr);
        udp_sock.send_relay_reg(session_id, relay_udp_addr).await;

        let conn = tokio::time::timeout(
            Duration::from_secs(8),
            endpoint.connect(vaddr, "rcs.local").context("start relayed QUIC connect")?,
        )
        .await
        .with_context(|| format!("中继握手超时，信令已连通，请检查双方到 {relay_udp_addr} 的 UDP 路由"))?
        .context("relayed QUIC handshake failed")?;

        if !force_relay {
            udp_sock.start_direct_upgrade(vaddr, conn.clone());
        }
        info!(
            "Session {session_id}: connected via public UDP relay ({relay_udp_addr})"
        );
        Ok((
            endpoint,
            Some((udp_sock, vaddr)),
            conn,
            ConnectionRoute::PublicRelay,
        ))
    }

    async fn finish_handshake(
        endpoint: Endpoint,
        route_source: Option<(Arc<RcsUdpSocket>, SocketAddr)>,
        conn: Connection,
        route: ConnectionRoute,
        password: Password,
        client_name: String,
        profile: StreamProfile,
    ) -> Result<Self> {
        // A closed connection says more than the stream that broke because of it.
        let failed = |err: anyhow::Error| closed_by(&conn, err);
        let (mut send, mut recv) = conn.open_bi().await.context("open control stream")?;

        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            token: password.client_proof(&conn)?,
            client_name,
            preferred_fps: match profile {
                StreamProfile::Gaming => 120,
                StreamProfile::Balanced => 60,
                StreamProfile::Office => 60,
            },
            preferred_bitrate_kbps: match profile {
                StreamProfile::Gaming => 20_000,
                StreamProfile::Balanced => 12_000,
                StreamProfile::Office => 8_000,
            },
            preferred_codec: MediaCodec::H264AnnexB,
            profile,
            want_audio: true,
        };
        let hello = ControlMessage::Hello(hello)
            .to_bytes_with_features(FEATURE_MEDIA_FEEDBACK | FEATURE_OPUS_AUDIO | FEATURE_DISPLAY_SWITCH | FEATURE_SCALING | FEATURE_RESOLUTION | FEATURE_POWER)?;
        write_frame(&mut send, &hello).await.map_err(failed)?;

        let reply = read_frame(&mut recv).await.map_err(failed)?;
        let (reply, features) = ControlMessage::from_bytes_with_features(&reply)?;
        let ack = match reply {
            ControlMessage::HelloAck(ack) => ack,
            other => return Err(anyhow!("unexpected handshake response: {other:?}")),
        };
        if !ack.accepted {
            // The code that follows tells the reason. Hosts have always sent one.
            let kind = match tokio::time::timeout(Duration::from_secs(1), conn.closed()).await {
                Ok(closed) => FailureKind::of_connection(&closed),
                Err(_) => FailureKind::WrongPassword,
            };
            let reason = ack.reason.unwrap_or_else(|| "unknown".into());
            return Err(ConnectFailure::new(kind, format!("host rejected session: {reason}")).into());
        }
        password.check_host(&conn, ack.reason.as_deref())?;

        let control_tx = Arc::new(Mutex::new(send));
        let (events_tx, events_rx) = mpsc::channel(256);
        let rtt_us = Arc::new(AtomicU64::new(0));
        let video_rx_count = Arc::new(AtomicU64::new(0));
        let video_drop_count = Arc::new(AtomicU64::new(0));
        let audio_rx_count = Arc::new(AtomicU64::new(0));

        // Task 1: control stream receiver
        let ctrl_events = events_tx.clone();
        let ctrl_rtt = rtt_us.clone();
        let ctrl_conn = conn.clone();
        tokio::spawn(async move {
            loop {
                match read_control(&mut recv).await {
                    Ok(ControlMessage::Pong { client_time_us, .. }) => {
                        let rtt = now_micros().saturating_sub(client_time_us);
                        ctrl_rtt.store(rtt, Ordering::Relaxed);
                    }
                    Ok(ControlMessage::ClipboardText(text)) => {
                        let _ = ctrl_events.send(ClientEvent::ClipboardText(text)).await;
                    }
                    Ok(ControlMessage::Display(info)) => {
                        let _ = ctrl_events.send(ClientEvent::Display(info)).await;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        let _ = ctrl_events
                            .send(ClientEvent::Disconnected(ConnectFailure::of(&closed_by(&ctrl_conn, err))))
                            .await;
                        break;
                    }
                }
            }
        });

        // Task 2: datagram media receiver + reassembler
        let dg_conn = conn.clone();
        let dg_events = events_tx.clone();
        let dg_ctrl = control_tx.clone();
        let v_rx = video_rx_count.clone();
        let v_drop = video_drop_count.clone();
        let a_rx = audio_rx_count.clone();
        tokio::spawn(async move {
            let mut video_reassembler = FrameReassembler::new(8);
            let mut audio_reassembler = FrameReassembler::new(8);
            let mut audio_receiver = AudioReceiver::default();
            let mut last_frame: Option<u32> = None;
            let mut broken = false;
            let mut asked: Option<std::time::Instant> = None;
            let mut recorder = ArrivalRecorder::default();
            let epoch = Instant::now();
            let mut report = tokio::time::interval(FEEDBACK_INTERVAL);
            report.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                let received = tokio::select! {
                    received = dg_conn.read_datagram() => received,
                    _ = report.tick() => {
                        for r in recorder.take_reports() {
                            let _ = dg_conn.send_datagram(r);
                        }
                        continue;
                    }
                };
                match received {
                    Ok(datagram) => {
                        if datagram.is_empty() {
                            continue;
                        }
                        if let Some(seq) = sequence_of(&datagram) {
                            recorder.receive(seq, epoch.elapsed().as_micros() as i64);
                        }
                        let kind_byte = datagram[0];
                        if kind_byte == MediaKind::Video as u8 {
                            if let Ok(res) = video_reassembler.push_datagram(datagram) {
                                if res.dropped_frames > 0 {
                                    v_drop.fetch_add(res.dropped_frames, Ordering::Relaxed);
                                    broken = true;
                                }
                                if let Some(frame) = res.frame {
                                    // Later frames build on a missing one, until the next keyframe.
                                    if frame.is_keyframe {
                                        broken = false;
                                    } else if last_frame.is_some_and(|id| frame.frame_id != id.wrapping_add(1)) {
                                        broken = true;
                                    }
                                    last_frame = Some(frame.frame_id);
                                    v_rx.fetch_add(1, Ordering::Relaxed);
                                    let _ = dg_events.try_send(ClientEvent::VideoFrame(frame));
                                }
                            }
                            // Keyframes are large, so a lossy link must not ask for them constantly.
                            if broken && asked.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                                asked = Some(std::time::Instant::now());
                                // Waiting here would delay arrival times.
                                let ctrl = dg_ctrl.clone();
                                tokio::spawn(async move {
                                    let mut tx = ctrl.lock().await;
                                    let _ = write_control(&mut tx, &ControlMessage::RequestKeyFrame).await;
                                });
                            }
                        } else if kind_byte == MediaKind::Audio as u8 {
                            if let Ok(res) = audio_reassembler.push_datagram(datagram) {
                                if let Some(frame) = res.frame {
                                    a_rx.fetch_add(1, Ordering::Relaxed);
                                    for frame in audio_receiver.receive(frame) {
                                        let _ = dg_events.try_send(ClientEvent::AudioFrame(frame));
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let _ = dg_events
                            .send(ClientEvent::Disconnected(ConnectFailure::of(&err.into())))
                            .await;
                        break;
                    }
                }
            }
        });

        // Task 3: periodic RTT ping
        let ping_ctrl = control_tx.clone();
        let ping_conn = conn.clone();
        tokio::spawn(async move {
            let mut seq = 0u64;
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                if ping_conn.close_reason().is_some() {
                    break;
                }
                seq += 1;
                let msg = ControlMessage::Ping {
                    seq,
                    client_time_us: now_micros(),
                };
                let mut tx = ping_ctrl.lock().await;
                if write_control(&mut tx, &msg).await.is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            endpoint,
            conn,
            control_tx,
            ack,
            can_switch_display: features & FEATURE_DISPLAY_SWITCH != 0,
            can_scale: features & FEATURE_SCALING != 0,
            can_power: features & FEATURE_POWER != 0,
            route,
            route_source,
            rtt_us,
            video_rx_count,
            video_drop_count,
            audio_rx_count,
            events_rx,
        })
    }

    pub async fn send_input(&self, event: InputEvent) -> Result<()> {
        if matches!(event, InputEvent::NextDisplay) && !self.can_switch_display {
            return Err(anyhow!("host does not support switching displays"));
        }
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::Input(event)).await
    }

    pub async fn request_keyframe(&self) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::RequestKeyFrame).await
    }

    /// Asks the host for a smaller picture. 0 is the original size.
    pub async fn set_max_height(&self, height: u32) -> Result<()> {
        if !self.can_scale {
            return Err(anyhow!("host does not support changing the resolution"));
        }
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::SetMaxHeight(height)).await?;
        // A host encodes nothing while its screen is still, and this shows the change at once.
        write_control(&mut tx, &ControlMessage::RequestKeyFrame).await
    }

    /// Puts the host's computer to sleep or restarts it.
    pub async fn power(&self, action: PowerAction) -> Result<()> {
        if !self.can_power {
            return Err(anyhow!("host does not support sleep and restart"));
        }
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::Power(action)).await
    }

    /// Only after a [`ClientEvent::Display`], because other hosts end the connection.
    pub async fn set_resolution(&self, wanted: Resolution) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::SetResolution(wanted)).await
    }

    pub async fn send_clipboard(&self, text: String) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::ClipboardText(text)).await
    }

    pub async fn update_config(
        &self,
        fps: u32,
        bitrate_kbps: u32,
        profile: StreamProfile,
    ) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(
            &mut tx,
            &ControlMessage::UpdateConfig {
                fps,
                bitrate_kbps,
                profile,
            },
        )
        .await
    }

    pub async fn next_event(&mut self) -> Option<ClientEvent> {
        self.events_rx.recv().await
    }

    /// Counts everything the network delivers, for a [`crate::LinkMonitor`].
    pub fn packets_received(&self) -> u64 {
        self.conn.stats().udp_rx.datagrams
    }

    pub fn stats(&self) -> ClientStats {
        let route = self
            .route_source
            .as_ref()
            .and_then(|(sock, vaddr)| sock.active_route(*vaddr))
            .unwrap_or(self.route);
        ClientStats {
            rtt_us: self.rtt_us.load(Ordering::Relaxed),
            video_frames_received: self.video_rx_count.load(Ordering::Relaxed),
            video_frames_dropped: self.video_drop_count.load(Ordering::Relaxed),
            audio_frames_received: self.audio_rx_count.load(Ordering::Relaxed),
            route,
        }
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"client disconnect");
        self.endpoint.close(0u32.into(), b"client shutdown");
    }

    /// Like [`Self::close`], and waits until the host has been told. See [`HostServer::shutdown`].
    pub async fn shutdown(&self) {
        self.close();
        let _ = tokio::time::timeout(GOODBYE, self.endpoint.wait_idle()).await;
    }
}

/// Replaces an error by the reason why the connection was closed, if it was.
fn closed_by(conn: &Connection, err: anyhow::Error) -> anyhow::Error {
    conn.close_reason().map_or(err, anyhow::Error::from)
}

fn start_direct_race(
    endpoint: &Endpoint,
    candidates: &[(SocketAddr, ConnectionRoute)],
) -> (
    mpsc::Receiver<(Connection, ConnectionRoute)>,
    Vec<tokio::task::JoinHandle<()>>,
) {
    let (tx, rx) = mpsc::channel(candidates.len().max(1));
    let mut handles = Vec::with_capacity(candidates.len());

    for &(addr, route) in candidates {
        let ep = endpoint.clone();
        let tx_c = tx.clone();
        handles.push(tokio::spawn(async move {
            if let Ok(connecting) = ep.connect(addr, "rcs.local") {
                if let Ok(conn) = connecting.await {
                    if let Err(err) = tx_c.send((conn, route)).await {
                        err.0 .0.close(0u32.into(), b"lost race");
                    }
                }
            }
        }));
    }
    drop(tx);
    (rx, handles)
}

fn cleanup_direct_race(
    handles: Vec<tokio::task::JoinHandle<()>>,
    mut rx: mpsc::Receiver<(Connection, ConnectionRoute)>,
) {
    for h in handles {
        h.abort();
    }
    rx.close();
    while let Ok((conn, _)) = rx.try_recv() {
        conn.close(0u32.into(), b"lost race");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReconnectPolicy;
    use rcs_protocol::{
        MouseButton,
        decode_probe, decode_relay_data, decode_relay_reg, encode_probe_ack, PeerInfo,
        RELAY_ROLE_HOST,
    };
    use std::collections::HashMap;
    use tokio::net::{TcpListener, UdpSocket};

    /// Connects with the given feature bits and returns the audio codec of the handshake and of
    /// the first 20 audio datagrams, and their total payload.
    async fn audio_seen_by(addr: SocketAddr, features: Option<u32>) -> (Option<MediaCodec>, Vec<u8>, usize) {
        let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        endpoint.set_default_client_config(make_client_config().unwrap());
        let conn = endpoint.connect(addr, "rcs.local").unwrap().await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = ControlMessage::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            token: Password::new_during("t", async { Ok(()) }).await.unwrap().0.client_proof(&conn).unwrap(),
            client_name: "c".into(),
            profile: StreamProfile::Balanced,
            want_audio: true,
            preferred_fps: 60,
            preferred_bitrate_kbps: 12_000,
            preferred_codec: MediaCodec::H264AnnexB,
        });
        let hello = match features {
            Some(f) => hello.to_bytes_with_features(f).unwrap(),
            None => hello.to_bytes().unwrap(),
        };
        write_frame(&mut send, &hello).await.unwrap();
        let ControlMessage::HelloAck(ack) = read_control(&mut recv).await.unwrap() else { panic!() };
        let (mut codecs, mut bytes) = (Vec::new(), 0);
        while codecs.len() < 20 {
            let wait = Duration::from_secs(5);
            let d = tokio::time::timeout(wait, conn.read_datagram()).await.expect("no audio").unwrap();
            codecs.push(d[1]);
            bytes += usize::from(u16::from_be_bytes([d[20], d[21]]));
        }
        codecs.dedup();
        (ack.audio_codec, codecs, bytes)
    }

    #[tokio::test]
    async fn the_latest_choice_of_a_connected_client_sets_the_height() {
        let host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let media = host.media_sender();
        let (a, b) = (connect(addr, "private").await.unwrap(), connect(addr, "private").await.unwrap());
        let becomes = |wanted: u32| {
            let media = media.clone();
            async move {
                let reached = async {
                    while media.video_max_height().await != wanted {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(5), reached).await.expect("wrong height");
            }
        };
        assert!(a.can_scale);
        assert_eq!(media.video_max_height().await, 0);
        a.set_max_height(1080).await.unwrap();
        becomes(1080).await;
        b.set_max_height(1).await.unwrap();
        becomes(360).await;
        b.close();
        becomes(1080).await;
        a.set_max_height(0).await.unwrap();
        becomes(0).await;
        host.close();
    }

    #[tokio::test]
    async fn clients_choose_the_desktop_size_until_they_leave() {
        let host = test_host("127.0.0.1:0", "private");
        let media = host.media_sender();
        let info = DisplayInfo { current: (2560, 1440), original: (2560, 1440), sizes: vec![(2560, 1440)], error: None };
        media.set_display(info.clone()).await;
        let mut a = connect(host.local_addr().unwrap(), "private").await.unwrap();
        let next = async |a: &mut ClientSession| loop {
            let event = tokio::time::timeout(Duration::from_secs(5), a.next_event()).await.expect("no display");
            if let ClientEvent::Display(info) = event.unwrap() { return info }
        };
        assert_eq!(next(&mut a).await, info);
        let becomes = async |wanted| {
            let reached = async {
                while media.resolution().await != wanted { tokio::time::sleep(Duration::from_millis(5)).await }
            };
            tokio::time::timeout(Duration::from_secs(5), reached).await.expect("wrong size");
        };
        assert_eq!(media.resolution().await, None);
        a.set_resolution(Resolution::Shape(2360, 1640)).await.unwrap();
        becomes(Some(Resolution::Shape(2360, 1640))).await;
        let changed = DisplayInfo { current: (2072, 1440), ..info };
        media.set_display(changed.clone()).await;
        assert_eq!(next(&mut a).await, changed);
        a.close();
        becomes(None).await;
        host.close();
    }

    #[tokio::test]
    async fn opus_only_goes_to_clients_that_know_it() {
        let server = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "t".into(),
            relay_token: String::new(),
            host_name: "h".into(),
            width: 1280,
            height: 720,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: Some(MediaCodec::PcmS16Le48kStereo),
            relay_addr: None,
            device_id: None,
            platform: None,
        })
        .unwrap();
        let addr = server.local_addr().unwrap();
        let media = server.media_sender();
        let sound = media.clone();
        let sender = tokio::spawn(async move {
            // 7 ms at a time: Opus frames must not depend on how the host cuts its audio.
            let mut clock = tokio::time::interval(Duration::from_millis(7));
            for n in 0u32.. {
                clock.tick().await;
                let pcm: Vec<u8> = (0..336u32)
                    .flat_map(|i| {
                        let t = f64::from(n * 336 + i) / 48_000.0;
                        let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
                        [v.to_le_bytes(), v.to_le_bytes()].concat()
                    })
                    .collect();
                sound.send_audio_frame(MediaCodec::PcmS16Le48kStereo, u64::from(n) * 7000, pcm);
            }
        });
        let mut client =
            ClientSession::connect(addr, "t".into(), "c".into(), StreamProfile::Balanced).await.unwrap();
        let (old, new) =
            tokio::join!(audio_seen_by(addr, None), audio_seen_by(addr, Some(FEATURE_OPUS_AUDIO)));
        assert_eq!((old.0, old.1), (Some(MediaCodec::PcmS16Le48kStereo), vec![10]));
        assert_eq!((new.0, new.1), (Some(MediaCodec::Opus48kStereo), vec![11]));
        assert!(new.2 < 20 * 200, "{} bytes in 20 Opus frames", new.2);

        // The application gets PCM either way.
        let mut pcm = Vec::new();
        while pcm.len() < 48_480 {
            let event = tokio::time::timeout(Duration::from_secs(5), client.next_event()).await;
            if let ClientEvent::AudioFrame(f) = event.expect("no audio").expect("disconnected") {
                assert_eq!((f.codec, f.data.len()), (MediaCodec::PcmS16Le48kStereo, 1920));
                pcm.extend(f.data.chunks_exact(4).map(|b| i16::from_le_bytes([b[0], b[1]])));
            }
        }
        sender.abort();
        pcm.drain(..480); // the codec needs a moment to start
        let ups = pcm.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        let loudest = pcm.iter().map(|v| v.unsigned_abs()).max().unwrap();
        println!("one second: {ups} Hz, peak {loudest}");
        assert!((438..=442).contains(&ups) && (7_500..8_600).contains(&loudest));
    }

    #[tokio::test]
    async fn loopback_quic_session_media_and_input() {
        let mut server = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "secret".into(),
            relay_token: String::new(),
            host_name: "test-host".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: Some(MediaCodec::PcmS16Le48kStereo),
            relay_addr: None,
            device_id: None,
            platform: None,
        })
        .unwrap();
        let addr = server.local_addr().unwrap();
        let media_tx = server.media_sender();

        let mut client = ClientSession::connect(
            addr,
            "secret".into(),
            "test-client".into(),
            StreamProfile::Gaming,
        )
        .await
        .unwrap();

        assert_eq!(client.route, ConnectionRoute::Direct);
        assert_eq!(client.ack.width, 1920);
        assert_eq!(client.ack.height, 1080);

        client
            .send_input(InputEvent::MouseMoveRelative { dx: 12, dy: -7 })
            .await
            .unwrap();

        let mut got_input = false;
        for _ in 0..5 {
            if let Some(ev) = tokio::time::timeout(Duration::from_secs(2), server.next_event())
                .await
                .unwrap()
            {
                if let HostEvent::Input(InputEvent::MouseMoveRelative { dx: 12, dy: -7 }) = ev {
                    got_input = true;
                    break;
                }
            }
        }
        assert!(got_input);
        assert!(client.can_switch_display);
        assert!(client.can_power);
        client.power(PowerAction::Sleep).await.unwrap();
        let slept = async {
            while !matches!(server.next_event().await, Some(HostEvent::Power(PowerAction::Sleep))) {}
        };
        tokio::time::timeout(Duration::from_secs(5), slept).await.expect("no power event");
        client.send_input(InputEvent::NextDisplay).await.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), server.next_event()).await.unwrap();
        assert!(matches!(event, Some(HostEvent::Input(InputEvent::NextDisplay))));

        // This client connected before adaptation was enabled, isolating the explicit caps.
        media_tx.set_max_video_bitrate(25_000);
        assert_eq!(media_tx.video_bitrate_kbps().await, Some(20_000));
        for (requested, expected) in [(4000, 4000), (1, 500), (0, 25_000), (30_000, 25_000)] {
            client.update_config(60, requested, StreamProfile::Balanced).await.unwrap();
            let event = tokio::time::timeout(Duration::from_secs(2), server.next_event()).await.unwrap();
            assert!(matches!(event, Some(HostEvent::UpdateConfig { .. })));
            assert_eq!(media_tx.video_bitrate_kbps().await, Some(expected));
        }

        let peer = canonical(media_tx.clients.read().await[0].conn.remote_address());
        media_tx.send_wallpaper(peer, b"preview").await.unwrap();
        let preview = tokio::time::timeout(Duration::from_secs(2), client.receive_wallpaper())
            .await.unwrap().unwrap();
        assert_eq!(preview, b"preview");

        let fake_h264 = vec![0x67u8; 4500];
        media_tx
            .send_video_frame(MediaCodec::H264AnnexB, true, 99999, &fake_h264)
            .await;

        let ev = tokio::time::timeout(Duration::from_secs(2), client.next_event())
            .await
            .unwrap()
            .unwrap();
        match ev {
            ClientEvent::VideoFrame(frame) => {
                assert!(frame.is_keyframe);
                assert_eq!(frame.data.len(), 4500);
            }
            other => panic!("expected VideoFrame, got {other:?}"),
        }

        client.close();
        server.close();
    }

    #[tokio::test]
    async fn end_to_end_encrypted_quic_over_udp_relay() {
        // Spin up an in-process mini rcs-relay (TCP signaling + UDP STUN/relay)
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_tcp_addr = tcp_listener.local_addr().unwrap();
        let udp_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let relay_udp_port = udp_sock.local_addr().unwrap().port();

        let udp_task_sock = udp_sock.clone();
        tokio::spawn(async move {
            let mut sessions: HashMap<u64, (Option<SocketAddr>, Option<SocketAddr>)> =
                HashMap::new();
            let mut buf = vec![0u8; 65535];
            loop {
                let Ok((n, src)) = udp_task_sock.recv_from(&mut buf).await else {
                    break;
                };
                let pkt = &buf[..n];
                if let Some(nonce) = decode_probe(pkt) {
                    let _ = udp_task_sock.send_to(&encode_probe_ack(nonce, src), src).await;
                } else if let Some((sid, role)) = decode_relay_reg(pkt) {
                    let entry = sessions.entry(sid).or_insert((None, None));
                    if role == RELAY_ROLE_HOST {
                        entry.0 = Some(src);
                    } else {
                        entry.1 = Some(src);
                    }
                } else if let Some((sid, role, _)) = decode_relay_data(pkt) {
                    let entry = sessions.entry(sid).or_insert((None, None));
                    let dst = if role == RELAY_ROLE_HOST {
                        entry.0 = Some(src);
                        entry.1
                    } else {
                        entry.1 = Some(src);
                        entry.0
                    };
                    if let Some(target) = dst {
                        let _ = udp_task_sock.send_to(pkt, target).await;
                    }
                }
            }
        });

        tokio::spawn(async move {
            let peers: Arc<RwLock<HashMap<String, (PeerInfo, mpsc::UnboundedSender<RelayMessage>)>>> =
                Arc::new(RwLock::new(HashMap::new()));
            loop {
                let Ok((stream, _)) = tcp_listener.accept().await else {
                    break;
                };
                let peers_ref = peers.clone();
                tokio::spawn(async move {
                    let (mut r, mut w) = stream.into_split();
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    tokio::spawn(async move {
                        while let Some(m) = rx.recv().await {
                            if write_relay_msg(&mut w, &m).await.is_err() {
                                break;
                            }
                        }
                    });
                    while let Ok(msg) = read_relay_msg(&mut r).await {
                        match msg {
                            RelayMessage::RegisterHost { token, peer } => {
                                assert_eq!(token, "relay-secret");
                                peers_ref
                                    .write()
                                    .await
                                    .insert(peer.device_id.clone(), (peer, tx.clone()));
                                let _ = tx.send(RelayMessage::Registered {
                                    accepted: true,
                                    reason: None,
                                    relay_udp_port,
                                });
                            }
                            RelayMessage::ListPeers { .. } => {
                                let list = peers_ref
                                    .read()
                                    .await
                                    .values()
                                    .map(|(p, _)| p.clone())
                                    .collect();
                                let _ = tx.send(RelayMessage::PeerList { peers: list });
                            }
                            RelayMessage::RequestConnect {
                                token, target_device_id, ..
                            } => {
                                assert_eq!(token, "relay-secret");
                                if let Some((info, host_tx)) =
                                    peers_ref.read().await.get(&target_device_id).cloned()
                                {
                                    let _ = host_tx.send(RelayMessage::IncomingConnect {
                                        session_id: 42,
                                        client_public_addr: None,
                                        client_lan_addrs: vec![],
                                        relay_udp_port,
                                    });
                                    let _ = tx.send(RelayMessage::ConnectOffer {
                                        accepted: true,
                                        reason: None,
                                        session_id: 42,
                                        host_public_addr: info.public_addr,
                                        host_lan_addrs: info.lan_addrs,
                                        relay_udp_port,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        });

        let host = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "device-secret".into(),
            relay_token: "relay-secret".into(),
            host_name: "relayed-host".into(),
            width: 1280,
            height: 720,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: None,
            relay_addr: Some(relay_tcp_addr.to_string()),
            device_id: Some("WIN-999001".into()),
            platform: Some("windows".into()),
        })
        .unwrap();

        // Wait for host registration to show up in peer list
        let mut found = false;
        for _ in 0..20 {
            if let Ok(list) =
                crate::list_online_peers(&relay_tcp_addr.to_string(), "relay-secret").await
            {
                if list.iter().any(|p| p.device_id == "WIN-999001") {
                    found = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(found, "host should appear in public relay peer list");

        // Force full encrypted QUIC-over-UDP relay path!
        let stages = std::sync::Mutex::new(Vec::new());
        let mut client = ClientSession::connect_via_relay_observed(
            &relay_tcp_addr.to_string(),
            "relay-secret".into(),
            "WIN-999001".into(),
            "device-secret".into(),
            "ios-ipad".into(),
            StreamProfile::Office,
            true,
            &|stage| stages.lock().unwrap().push(stage),
        )
        .await
        .unwrap();
        assert_eq!(
            stages.into_inner().unwrap(),
            [ConnectStage::FindingDevice, ConnectStage::Relay, ConnectStage::Handshake]
        );

        assert_eq!(client.route, ConnectionRoute::PublicRelay);
        assert_eq!(client.ack.host_name, "relayed-host");

        // Verify media frame crosses UDP relay end-to-end
        host.media_sender()
            .send_video_frame(MediaCodec::H264AnnexB, true, 55555, &vec![0x42u8; 3200])
            .await;

        let ev = tokio::time::timeout(Duration::from_secs(3), client.next_event())
            .await
            .unwrap()
            .unwrap();
        match ev {
            ClientEvent::VideoFrame(f) => assert_eq!(f.data.len(), 3200),
            other => panic!("expected VideoFrame over relay, got {other:?}"),
        }

        client.close();
        host.close();
    }

    fn test_host(bind: &str, password: &str) -> HostServer {
        limited_host(bind, password, Limits::default())
    }

    fn limited_host(bind: &str, password: &str, limits: Limits) -> HostServer {
        let config = HostServerConfig {
            bind_addr: bind.parse().unwrap(),
            token: password.into(),
            relay_token: String::new(),
            host_name: "h".into(),
            width: 1,
            height: 1,
            fps: 1,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: None,
            relay_addr: None,
            device_id: None,
            platform: None,
        };
        HostServer::bind_with(config, limits).unwrap()
    }

    async fn open_tools(addr: SocketAddr, password: &str) -> Result<tools::ToolClient> {
        let address = addr.to_string();
        let target =
            ToolTarget { relay: "", relay_token: "", device: "", address: &address, token: password, force_relay: false };
        let connect = tools::ToolClient::connect(&target);
        Ok(tokio::time::timeout(Duration::from_secs(5), connect).await.expect("no answer")?.0)
    }

    /// Fails with what the application would show.
    async fn error_of<T>(attempt: impl std::future::Future<Output = Result<T>>) -> String {
        format!("{:#}", attempt.await.err().expect("got in"))
    }

    const LOCKED: &str = "密码错误次数过多";

    #[tokio::test]
    async fn guessing_locks_sessions_and_tools_together() {
        let (time, clock) = rcs_guard::manual_clock();
        let host = limited_host(
            "127.0.0.1:0",
            "private",
            Limits { limiter: Limiter::new(Default::default(), clock), ..Limits::default() },
        );
        let v4 = host.local_addr().unwrap();
        let v6 = SocketAddr::new("::1".parse().unwrap(), v4.port());
        let mut before = connect(v4, "private").await.unwrap();

        // Neither way alone reaches the limit of five.
        for _ in 0..2 {
            assert!(!error_of(connect(v4, "wrong")).await.contains(LOCKED));
            assert!(error_of(open_tools(v4, "wrong")).await.contains("密码不正确"));
        }
        // Success starts the count again.
        open_tools(v4, "private").await.unwrap();
        for _ in 0..2 {
            assert!(!error_of(connect(v4, "wrong")).await.contains(LOCKED));
            assert!(error_of(open_tools(v4, "wrong")).await.contains("密码不正确"));
        }
        assert!(!error_of(connect(v4, "wrong")).await.contains(LOCKED));

        for password in ["private", "wrong"] {
            for err in [error_of(connect(v4, password)).await, error_of(open_tools(v4, password)).await] {
                assert!(err.contains("连接密码错误次数过多，请在 30 秒后再试"), "{err}");
            }
        }
        // Others are not affected, nor are sessions that are already open.
        connect(v6, "private").await.unwrap().close();
        host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, &[7; 9]).await;
        let event = tokio::time::timeout(Duration::from_secs(3), before.next_event()).await.unwrap();
        assert!(matches!(event, Some(ClientEvent::VideoFrame(_))), "{event:?}");

        *time.lock().unwrap() += Duration::from_secs(30);
        open_tools(v4, "private").await.unwrap();
        // The count is gone, too.
        assert!(!error_of(connect(v4, "wrong")).await.contains(LOCKED));
        connect(v4, "private").await.unwrap().close();
        host.close();
    }

    #[tokio::test]
    async fn relayed_sessions_share_a_source() {
        let host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        // Each session has another virtual address. The host itself stands in for the relay.
        let relayed = |session: u64, password: &'static str| async move {
            let socket = make_client_socket("").unwrap();
            let mut endpoint = Endpoint::new_with_abstract_socket(
                EndpointConfig::default(), None, socket.clone(), Arc::new(TokioRuntime),
            )
            .unwrap();
            endpoint.set_default_client_config(make_client_config().unwrap());
            let virtual_addr = socket.register_relay_route(session, addr);
            let conn = endpoint.connect(virtual_addr, "rcs.local").unwrap().await.unwrap();
            let (password, route) = (Password::new(password), ConnectionRoute::PublicRelay);
            ClientSession::finish_handshake(endpoint, Some((socket, virtual_addr)), conn, route, password, "c".into(), StreamProfile::Office).await
        };
        relayed(70_001, "private").await.unwrap().close();
        for session in 70_002..70_007 {
            assert!(!error_of(relayed(session, "wrong")).await.contains(LOCKED));
        }
        assert!(error_of(relayed(70_007, "private")).await.contains(LOCKED));
        // Imitating a relay is no second chance for a direct client.
        assert!(error_of(connect(addr, "private")).await.contains(LOCKED));
        host.close();
    }

    #[tokio::test]
    async fn an_old_client_is_not_a_guess() {
        let host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        for _ in 0..8 {
            let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            endpoint.set_default_client_config(make_client_config().unwrap());
            let conn = endpoint.connect(addr, "rcs.local").unwrap().await.unwrap();
            let (mut send, _recv) = conn.open_bi().await.unwrap();
            let request = ControlMessage::OpenTools { protocol_version: PROTOCOL_VERSION + 1, token: "x".into() };
            write_control(&mut send, &request).await.unwrap();
            conn.closed().await;
        }
        connect(addr, "private").await.unwrap().close();
        host.close();
    }

    /// Connects without sending anything.
    async fn silent(addr: SocketAddr) -> Result<(Endpoint, Connection)> {
        let bind = if addr.is_ipv4() { "127.0.0.1:0" } else { "[::1]:0" };
        let mut endpoint = Endpoint::client(bind.parse().unwrap()).unwrap();
        endpoint.set_default_client_config(make_client_config().unwrap());
        let conn = endpoint.connect(addr, "rcs.local").unwrap().await?;
        Ok((endpoint, conn))
    }

    /// Logs in, and leaves reading and writing to the test.
    async fn raw_session(addr: SocketAddr) -> (Endpoint, Connection, SendStream, RecvStream) {
        let (endpoint, conn) = silent(addr).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = ControlMessage::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            token: Password::new("private").client_proof(&conn).unwrap(),
            client_name: "raw".into(),
            profile: StreamProfile::Office,
            want_audio: false,
            preferred_fps: 60,
            preferred_bitrate_kbps: 0,
            preferred_codec: MediaCodec::H264AnnexB,
        });
        write_control(&mut send, &hello).await.unwrap();
        assert!(matches!(read_control(&mut recv).await.unwrap(), ControlMessage::HelloAck(ack) if ack.accepted));
        (endpoint, conn, send, recv)
    }

    /// The code the host closes the connection with.
    async fn close_code(conn: &Connection) -> u64 {
        let reason = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await.expect("still open");
        let ConnectionError::ApplicationClosed(close) = reason else { panic!("{reason:?}") };
        close.error_code.into_inner()
    }

    #[tokio::test]
    async fn who_does_not_log_in_is_disconnected() {
        let limits = Limits { login: Duration::from_secs(1), ..Limits::default() };
        let host = limited_host("127.0.0.1:0", "private", limits);
        let addr = host.local_addr().unwrap();
        let mut session = connect(addr, "private").await.unwrap();
        let start = Instant::now();
        let ((_a, quiet), (_b, unfinished)) = tokio::try_join!(silent(addr), silent(addr)).unwrap();
        // Announces more than it sends.
        let (mut send, _recv) = unfinished.open_bi().await.unwrap();
        send.write_all(&[0, 0, 1, 0, 7]).await.unwrap();
        for conn in [quiet, unfinished] {
            assert_eq!(close_code(&conn).await, CLOSE_LOGIN_TIMEOUT.into());
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        // Sessions stay open for longer than that.
        host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, &[7; 9]).await;
        let event = tokio::time::timeout(Duration::from_secs(3), session.next_event()).await.unwrap();
        assert!(matches!(event, Some(ClientEvent::VideoFrame(_))), "{event:?}");
        host.close();
    }

    #[tokio::test]
    async fn only_the_first_message_has_to_be_short() {
        let mut host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let (_endpoint, conn) = silent(addr).await.unwrap();
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        let start = Instant::now();
        // The length alone is enough.
        send.write_all(&(MAX_LOGIN_BYTES as u32 + 1).to_be_bytes()).await.unwrap();
        assert_eq!(close_code(&conn).await, CLOSE_BAD_LOGIN.into());
        assert!(start.elapsed() < Duration::from_secs(3));

        let session = connect(addr, "private").await.unwrap();
        let text = "长".repeat(1_000_000);
        session.send_clipboard(text.clone()).await.unwrap();
        let received = async {
            loop {
                if let Some(HostEvent::ClipboardText(text)) = host.next_event().await {
                    break text;
                }
            }
        };
        assert!(tokio::time::timeout(Duration::from_secs(5), received).await.unwrap() == text);
        host.close();
    }

    #[tokio::test]
    async fn waiting_connections_do_not_shut_others_out() {
        let limits = Limits { waiting: WaitingRoom::new(6, 4), ..Limits::default() };
        let host = limited_host("127.0.0.1:0", "private", limits);
        let v4 = host.local_addr().unwrap();
        let v6 = SocketAddr::new("::1".parse().unwrap(), v4.port());
        let mut session = connect(v4, "private").await.unwrap();
        // Half of them have to prove their address first.
        let mut waiting = Vec::new();
        for _ in 0..4 {
            waiting.push(silent(v4).await.unwrap());
        }
        let refused = |result: Result<ClientSession>| {
            let err = format!("{:#}", result.err().expect("got in"));
            assert!(err.contains("refused"), "{err}");
        };
        refused(connect(v4, "private").await);
        // Neither other sources nor sessions are affected, and a login frees its place.
        let mut others = Vec::new();
        for _ in 0..4 {
            others.push(connect(v6, "private").await.unwrap());
        }
        host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, &[7; 9]).await;
        let event = tokio::time::timeout(Duration::from_secs(3), session.next_event()).await.unwrap();
        assert!(matches!(event, Some(ClientEvent::VideoFrame(_))), "{event:?}");
        for _ in 0..2 {
            waiting.push(silent(v6).await.unwrap());
        }
        refused(connect(v6, "private").await);

        for (_, conn) in &waiting {
            conn.close(0u32.into(), b"");
        }
        let again = async {
            while connect(v4, "private").await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), again).await.expect("places are not freed");
        host.close();
    }

    #[tokio::test]
    async fn many_devices_can_reconnect_at_once() {
        let host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let mut attempts = tokio::task::JoinSet::new();
        for _ in 0..12 {
            attempts.spawn(async move { connect(addr, "private").await.map(|_| ()) });
        }
        while let Some(result) = attempts.join_next().await {
            result.unwrap().unwrap();
        }
        host.close();
    }

    #[tokio::test]
    async fn a_stuck_client_holds_up_nobody() {
        let limits = Limits { stall: Duration::from_secs(2), ..Limits::default() };
        let host = limited_host("127.0.0.1:0", "private", limits);
        let addr = host.local_addr().unwrap();
        let media = host.media_sender();
        let (_endpoint, stuck, _send, _unread) = raw_session(addr).await;
        let mut session = connect(addr, "private").await.unwrap();
        let (mut texts, mut slowest) = (Vec::new(), Duration::ZERO);
        // More than the stuck client's receive window, for less time than it has.
        for round in 0..10 {
            let start = Instant::now();
            media.broadcast_clipboard(format!("{round}{}", "x".repeat(900_000))).await;
            connect(addr, "private").await.unwrap().close();
            media.send_video_frame(MediaCodec::H264AnnexB, true, round, &[7; 3000]).await;
            loop {
                match tokio::time::timeout(Duration::from_secs(2), session.next_event()).await {
                    Ok(Some(ClientEvent::VideoFrame(frame))) if frame.timestamp_us == round => break,
                    Ok(Some(ClientEvent::ClipboardText(text))) => texts.push(text),
                    Ok(Some(ClientEvent::VideoFrame(_) | ClientEvent::AudioFrame(_))) => {}
                    other => panic!("round {round}: {other:?}"),
                }
            }
            slowest = slowest.max(start.elapsed());
        }
        println!("slowest round: {slowest:?}");
        assert!(slowest < Duration::from_millis(1500), "{slowest:?}");
        while !texts.last().is_some_and(|text| text.starts_with('9')) {
            match tokio::time::timeout(Duration::from_secs(5), session.next_event()).await.unwrap() {
                Some(ClientEvent::ClipboardText(text)) => texts.push(text),
                other => panic!("{other:?}"),
            }
        }
        assert!(texts.iter().all(|text| text.len() == 900_001));

        assert_eq!(close_code(&stuck).await, CLOSE_STALLED.into());
        let only_one = async {
            while media.client_count().await != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), only_one).await.expect("not removed");
        host.close();
    }

    async fn next_input(host: &mut HostServer) -> InputEvent {
        let next = async {
            loop {
                if let HostEvent::Input(input) = host.next_event().await.unwrap() {
                    break input;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), next).await.expect("no input")
    }

    fn key(hid_usage: u16, pressed: bool) -> InputEvent {
        InputEvent::Key { hid_usage, pressed }
    }

    fn button(button: MouseButton, pressed: bool) -> InputEvent {
        InputEvent::MouseButton { button, pressed }
    }

    #[tokio::test]
    async fn a_lost_client_holds_no_keys() {
        let mut host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let session = connect(addr, "private").await.unwrap();
        let pressed =
            [key(0xE0, true), key(0xE1, true), key(4, true), button(MouseButton::Left, true), button(MouseButton::Back, true)];
        for event in &pressed {
            session.send_input(event.clone()).await.unwrap();
        }
        // Released by the client itself, so not again by the host.
        session.send_input(key(4, false)).await.unwrap();
        for event in pressed.iter().chain([&key(4, false)]) {
            assert_eq!(next_input(&mut host).await, *event);
        }
        session.close();
        let released = [button(MouseButton::Back, false), button(MouseButton::Left, false), key(0xE1, false), key(0xE0, false)];
        for event in released {
            assert_eq!(next_input(&mut host).await, event);
        }
        let event = tokio::time::timeout(Duration::from_secs(3), host.next_event()).await.unwrap();
        assert!(matches!(event, Some(HostEvent::ClientDisconnected { .. })), "{event:?}");
        host.close();
    }

    #[tokio::test]
    async fn a_key_two_clients_hold_stays_down_until_both_are_gone() {
        let mut host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let (a, b) = (connect(addr, "private").await.unwrap(), connect(addr, "private").await.unwrap());
        for client in [&a, &b] {
            client.send_input(key(0xE0, true)).await.unwrap();
            assert_eq!(next_input(&mut host).await, key(0xE0, true));
        }
        a.close();
        loop {
            match tokio::time::timeout(Duration::from_secs(3), host.next_event()).await.unwrap().unwrap() {
                HostEvent::ClientDisconnected { .. } => break,
                HostEvent::Input(input) => panic!("{input:?}"),
                _ => {}
            }
        }
        b.send_input(key(5, true)).await.unwrap();
        assert_eq!(next_input(&mut host).await, key(5, true));
        // Stopping the host leaves nothing pressed either.
        assert_eq!(host.release_held(), [key(5, false), key(0xE0, false)]);
        host.close();
    }

    #[tokio::test]
    async fn a_flood_of_motion_loses_no_click_and_no_distance() {
        let mut host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let (_endpoint, conn, mut send, _recv) = raw_session(addr).await;
        let other = connect(addr, "private").await.unwrap();
        const MOVES: i32 = 20_000;
        // Far more than the queue holds, while nobody takes anything out of it.
        for n in 1..=MOVES {
            let motion = InputEvent::MouseMoveRelative { dx: 1, dy: 0 };
            write_control(&mut send, &ControlMessage::Input(motion)).await.unwrap();
            if n % 1000 == 0 {
                for pressed in [true, false] {
                    write_control(&mut send, &ControlMessage::Input(key((n / 1000) as u16, pressed))).await.unwrap();
                }
            }
        }
        write_control(&mut send, &ControlMessage::Input(button(MouseButton::Left, true))).await.unwrap();
        send.finish().unwrap();
        let full = async {
            while host.events_rx.len() < 512 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Gives the rest time to arrive at the full queue.
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        tokio::time::timeout(Duration::from_secs(5), full).await.expect("the queue never filled");

        let (mut distance, mut keys) = (0, Vec::new());
        loop {
            match next_input(&mut host).await {
                InputEvent::MouseMoveRelative { dx, .. } => distance += dx,
                InputEvent::Key { hid_usage, pressed } => {
                    assert_eq!(distance, i32::from(hid_usage) * 1000);
                    keys.push((hid_usage, pressed));
                }
                InputEvent::MouseButton { pressed: true, .. } => assert_eq!(distance, MOVES),
                InputEvent::MouseButton { pressed: false, .. } => break,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(keys, (1..=20).flat_map(|hid| [(hid, true), (hid, false)]).collect::<Vec<_>>());
        other.send_input(key(4, true)).await.unwrap();
        assert_eq!(next_input(&mut host).await, key(4, true));
        conn.close(0u32.into(), b"");
        host.close();
    }

    #[tokio::test]
    async fn clipboard_texts_and_pongs_do_not_mix() {
        let host = test_host("127.0.0.1:0", "private");
        let (_endpoint, _conn, mut send, mut recv) = raw_session(host.local_addr().unwrap()).await;
        const PINGS: u64 = 300;
        let pings = tokio::spawn(async move {
            for seq in 0..PINGS {
                write_control(&mut send, &ControlMessage::Ping { seq, client_time_us: 0 }).await.unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            send
        });
        let media = host.media_sender();
        let texts = tokio::spawn(async move {
            for n in 0..=100u32 {
                media.broadcast_clipboard(format!("{n:03}{}", "长".repeat(70_000))).await;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let (mut next_pong, mut last_text) = (0, -1);
        while next_pong < PINGS || last_text < 100 {
            let message = tokio::time::timeout(Duration::from_secs(5), read_control(&mut recv)).await;
            match message.expect("nothing more came").expect("broken message") {
                ControlMessage::Pong { seq, .. } => {
                    assert_eq!(seq, next_pong);
                    next_pong += 1;
                }
                ControlMessage::ClipboardText(text) => {
                    assert_eq!(text.len(), 210_003);
                    let n: i32 = text[..3].parse().unwrap();
                    assert!(n > last_text);
                    last_text = n;
                }
                other => panic!("{other:?}"),
            }
        }
        texts.await.unwrap();
        pings.await.unwrap();
        host.close();
    }

    async fn connect(addr: SocketAddr, password: &str) -> Result<ClientSession> {
        let connect = ClientSession::connect(addr, password.into(), "c".into(), StreamProfile::Office);
        tokio::time::timeout(Duration::from_secs(5), connect).await.expect("no answer")
    }

    #[tokio::test]
    async fn sessions_and_media_work_over_ipv6() {
        let mut host = test_host("127.0.0.1:0", "private");
        let v4 = host.local_addr().unwrap();
        let v6 = SocketAddr::new("::1".parse().unwrap(), v4.port());
        for addr in [v6, v4] {
            let mut client = connect(addr, "private").await.unwrap();
            loop {
                if let Some(HostEvent::ClientConnected { peer_addr, .. }) = host.next_event().await {
                    assert_eq!(peer_addr.is_ipv4(), addr.is_ipv4(), "{peer_addr}");
                    break;
                }
            }
            host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, &[7; 9000]).await;
            let event = tokio::time::timeout(Duration::from_secs(3), client.next_event()).await.unwrap();
            assert!(matches!(event, Some(ClientEvent::VideoFrame(f)) if f.data[..] == [7; 9000]));
            client.close();
        }
        host.close();
    }

    #[tokio::test]
    async fn the_public_password_does_not_open_ipv6() {
        let host = test_host("127.0.0.1:0", "dev-secret");
        let v4 = host.local_addr().unwrap();
        let v6 = SocketAddr::new("::1".parse().unwrap(), v4.port());
        // Free, because the host did not open it.
        let taken = std::net::UdpSocket::bind(v6);
        assert!(taken.is_ok(), "{taken:?}");
        connect(v4, "dev-secret").await.unwrap().close();
        host.close();
    }

    /// Lets a session that ended come back, quickly enough for a test.
    const QUICK: ReconnectPolicy = ReconnectPolicy {
        first_delay: Duration::from_millis(50),
        max_delay: Duration::from_millis(200),
        patience: Duration::from_secs(5),
        limit: Duration::from_secs(10),
    };

    async fn next_video(session: &mut ClientSession) -> Result<Bytes, ConnectFailure> {
        let next = async {
            loop {
                match session.next_event().await.expect("no reason given") {
                    ClientEvent::VideoFrame(frame) => return Ok(frame.data),
                    ClientEvent::Disconnected(failure) => return Err(failure),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), next).await.expect("nothing happened")
    }

    /// Starts a host on a port that an earlier one may still be giving back.
    async fn restart_host(addr: SocketAddr, password: &str) -> HostServer {
        let start = Instant::now();
        while std::net::UdpSocket::bind(addr).is_err() {
            assert!(start.elapsed() < Duration::from_secs(5), "the port stays in use");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        test_host(&addr.to_string(), password)
    }

    #[tokio::test]
    async fn a_session_comes_back_after_the_host_restarts() {
        let host = test_host("127.0.0.1:0", "private");
        let addr = host.local_addr().unwrap();
        let mut session = connect(addr, "private").await.unwrap();
        host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, b"before").await;
        assert_eq!(next_video(&mut session).await.unwrap(), "before");

        host.close();
        drop(host);
        let lost = next_video(&mut session).await.unwrap_err();
        assert_eq!(lost.kind, FailureKind::HostClosed, "{lost}");
        drop(session);
        let restart = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            restart_host(addr, "private").await
        };
        let (session, host) = tokio::join!(QUICK.run(lost, || connect(addr, "private")), restart);
        let mut session = session.unwrap();
        host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, b"after").await;
        assert_eq!(next_video(&mut session).await.unwrap(), "after");
        host.close();
    }

    #[tokio::test]
    async fn clients_do_not_return_to_a_host_that_stopped_sharing() {
        for (stopped, kind, tries) in [(true, FailureKind::HostStopped, false), (false, FailureKind::HostClosed, true)] {
            let host = test_host("127.0.0.1:0", "private");
            let mut session = connect(host.local_addr().unwrap(), "private").await.unwrap();
            if stopped {
                host.stop_sharing().await;
            } else {
                host.shutdown().await;
            }
            let lost = next_video(&mut session).await.unwrap_err();
            assert_eq!(lost.kind, kind, "{lost}");
            let tried = std::cell::Cell::new(false);
            let connect = || async {
                tried.set(true);
                Ok(())
            };
            assert_eq!(QUICK.run(lost, connect).await.is_ok(), tries);
            assert_eq!(tried.get(), tries);
        }
    }

    #[tokio::test]
    async fn a_silent_network_shows_before_the_connection_ends() {
        let host = test_host("127.0.0.1:0", "private");
        let (near, far) = (UdpSocket::bind("127.0.0.1:0").await.unwrap(), UdpSocket::bind("127.0.0.1:0").await.unwrap());
        far.connect(host.local_addr().unwrap()).await.unwrap();
        let addr = near.local_addr().unwrap();
        let broken = Arc::new(AtomicBool::new(false));
        let is_broken = broken.clone();
        tokio::spawn(async move {
            let (mut up, mut down) = ([0; 2048], [0; 2048]);
            let mut client = None;
            loop {
                let (to_host, len) = tokio::select! {
                    Ok((len, from)) = near.recv_from(&mut up) => {
                        client = Some(from);
                        (true, len)
                    }
                    Ok(len) = far.recv(&mut down) => (false, len),
                };
                if is_broken.load(Ordering::Relaxed) {
                    continue;
                }
                if to_host {
                    let _ = far.send(&up[..len]).await;
                } else if let Some(client) = client {
                    let _ = near.send_to(&down[..len], client).await;
                }
            }
        });
        let session = connect(addr, "private").await.unwrap();
        broken.store(true, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The packets are real, and the clock is not.
        let mut link = crate::LinkMonitor::default();
        let start = Instant::now();
        let second = |n| start + Duration::from_secs(n);
        let silent: Vec<_> = (0..5).map(|n| link.is_silent(session.packets_received(), second(n))).collect();
        assert_eq!(silent, [false, false, false, true, true]);

        broken.store(false, Ordering::Relaxed);
        let before = session.packets_received();
        let back = async {
            while session.packets_received() == before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), back).await.expect("nothing arrives");
        assert!(!link.is_silent(session.packets_received(), second(5)));
        session.close();
        host.close();
    }

    #[tokio::test]
    async fn refused_clients_try_only_once() {
        let start = Instant::now();
        let (time, clock) = rcs_guard::manual_clock();
        let host = limited_host(
            "127.0.0.1:0",
            "changed",
            Limits { limiter: Limiter::new(Default::default(), clock), ..Limits::default() },
        );
        let addr = host.local_addr().unwrap();
        let attempts = std::cell::Cell::new(0);
        let reconnect = |password: &'static str| {
            attempts.set(0);
            let lost = ConnectFailure::new(FailureKind::Interrupted, "lost");
            let attempts = &attempts;
            async move {
                let connect = || {
                    attempts.set(attempts.get() + 1);
                    connect(addr, password)
                };
                QUICK.run(lost, connect).await.err().expect("got in").kind
            }
        };
        for _ in 0..5 {
            assert_eq!(reconnect("old").await, FailureKind::WrongPassword);
            assert_eq!(attempts.get(), 1);
        }
        assert_eq!(reconnect("changed").await, FailureKind::LockedOut);
        assert_eq!(attempts.get(), 1);
        *time.lock().unwrap() += Duration::from_secs(30);
        connect(addr, "changed").await.unwrap().close();
        assert!(start.elapsed() < Duration::from_secs(5));
        host.close();
    }

    #[tokio::test]
    async fn an_incompatible_version_is_told_apart_from_a_wrong_password() {
        let host = test_host("127.0.0.1:0", "private");
        let (_endpoint, conn) = silent(host.local_addr().unwrap()).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let request = ControlMessage::OpenTools { protocol_version: PROTOCOL_VERSION + 1, token: "x".into() };
        write_control(&mut send, &request).await.unwrap();
        let answer = read_control(&mut recv).await.unwrap();
        assert!(matches!(&answer, ControlMessage::ToolsReady(Err(text)) if text.contains("版本不兼容")), "{answer:?}");
        assert_eq!(close_code(&conn).await, CLOSE_VERSION.into());
        host.close();
    }

    #[test]
    fn deriving_the_key_is_quick_enough() {
        let start = Instant::now();
        Password::new("private");
        println!("key derived in {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn wrong_passwords_are_refused() {
        for (host, client) in [("private", "other"), ("private", "dev-secret"), ("dev-secret", "private"), ("", "")] {
            let server = test_host("127.0.0.1:0", host);
            let result = connect(server.local_addr().unwrap(), client).await;
            assert!(result.is_err(), "{host:?} accepted {client:?}");
            server.close();
        }
    }

    #[tokio::test]
    async fn an_impostor_learns_no_password_and_is_noticed() {
        let endpoint = Endpoint::server(make_server_config().unwrap(), "127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = endpoint.local_addr().unwrap();
        // Accepts everybody, and sends the client's own proof back.
        let impostor = tokio::spawn(async move {
            let conn = endpoint.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let ControlMessage::Hello(hello) = read_control(&mut recv).await.unwrap() else { panic!() };
            let ack = HelloAck {
                accepted: true,
                reason: Some(hello.token.clone()),
                host_name: "h".into(),
                width: 1,
                height: 1,
                fps: 1,
                video_codec: MediaCodec::H264AnnexB,
                audio_codec: None,
            };
            write_control(&mut send, &ControlMessage::HelloAck(ack)).await.unwrap();
            conn.closed().await;
            hello.token
        });
        let err = connect(addr, "private").await.err().unwrap();
        assert!(err.to_string().contains("host identity not verified"), "{err:#}");
        assert_eq!(ConnectFailure::of(&err).kind, FailureKind::HostNotVerified);
        let seen = impostor.await.unwrap();
        assert!(!seen.contains("private"));
        // What it saw does not open the real host either.
        let host = test_host("127.0.0.1:0", "private");
        assert!(connect(host.local_addr().unwrap(), &seen).await.is_err());
        host.close();
    }

    #[tokio::test]
    async fn tools_say_when_the_host_is_too_old() {
        let server = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "secret".into(),
            relay_token: String::new(),
            host_name: "old".into(),
            width: 1,
            height: 1,
            fps: 1,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: None,
            relay_addr: None,
            device_id: None,
            platform: None,
        })
        .unwrap();
        let address = server.local_addr().unwrap().to_string();
        let target = ToolTarget {
            relay: "",
            relay_token: "",
            device: "",
            address: &address,
            token: "secret",
            force_relay: false,
        };
        // No host accepts this as a first message, just as an old one does not know the tools.
        let err = open_tool(&target, |_| ControlMessage::RequestKeyFrame).await.err().unwrap();
        assert!(err.to_string().contains("版本过旧"), "{err:#}");
        server.close();
    }

    #[tokio::test]
    async fn loopback_quic_clipboard_bidirectional() {
        let mut server = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "clip-secret".into(),
            relay_token: String::new(),
            host_name: "clip-host".into(),
            width: 1280,
            height: 720,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: None,
            relay_addr: None,
            device_id: None,
            platform: None,
        })
        .unwrap();
        let addr = server.local_addr().unwrap();

        let mut client = ClientSession::connect(
            addr,
            "clip-secret".into(),
            "clip-client".into(),
            StreamProfile::Office,
        )
        .await
        .unwrap();

        // Wait for Host to register the connected client
        let ev = tokio::time::timeout(Duration::from_secs(2), server.next_event())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev, HostEvent::ClientConnected { .. }));

        // Client -> Host clipboard text (skip initial RequestKeyFrame sent on connect)
        client
            .send_clipboard("hello from client 你好".into())
            .await
            .unwrap();
        let received_on_host = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match server.next_event().await {
                    Some(HostEvent::ClipboardText(text)) => break text,
                    Some(HostEvent::RequestKeyFrame) => continue,
                    other => panic!("expected HostEvent::ClipboardText, got {other:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(received_on_host, "hello from client 你好");

        // Host -> Client clipboard text
        server
            .media_sender()
            .broadcast_clipboard("reply from host 123".into())
            .await;
        let client_ev = tokio::time::timeout(Duration::from_secs(2), client.next_event())
            .await
            .unwrap()
            .unwrap();
        match client_ev {
            ClientEvent::ClipboardText(text) => assert_eq!(text, "reply from host 123"),
            other => panic!("expected ClientEvent::ClipboardText, got {other:?}"),
        }

        client.close();
        server.close();
    }
}

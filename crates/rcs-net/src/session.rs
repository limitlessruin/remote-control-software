use crate::fragment::{fragment_media_frame_default, FrameReassembler, ReassembledFrame};
use crate::tls::{make_client_config, make_server_config};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use rcs_protocol::{
    ControlMessage, Hello, HelloAck, InputEvent, MediaCodec, MediaKind, StreamProfile,
    PROTOCOL_VERSION,
};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{debug, info, warn};

const MAX_CONTROL_MSG_BYTES: usize = 4 * 1024 * 1024;

pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

pub async fn write_control(send: &mut SendStream, msg: &ControlMessage) -> Result<()> {
    let payload = msg.to_bytes()?;
    let len = payload.len() as u32;
    send.write_all(&len.to_be_bytes()).await?;
    send.write_all(&payload).await?;
    Ok(())
}

pub async fn read_control(recv: &mut RecvStream) -> Result<ControlMessage> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_MSG_BYTES {
        return Err(anyhow!("invalid control frame length: {len}"));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(ControlMessage::from_bytes(&buf)?)
}

#[derive(Debug, Clone)]
pub struct HostServerConfig {
    pub bind_addr: SocketAddr,
    pub token: String,
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: MediaCodec,
    pub audio_codec: Option<MediaCodec>,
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
    UpdateConfig {
        fps: u32,
        bitrate_kbps: u32,
        profile: StreamProfile,
    },
}

struct ActiveClient {
    conn: Connection,
    control_tx: Arc<Mutex<SendStream>>,
}

#[derive(Clone)]
pub struct HostMediaSender {
    clients: Arc<RwLock<Vec<ActiveClient>>>,
    video_frame_id: Arc<AtomicU32>,
    audio_frame_id: Arc<AtomicU32>,
}

impl HostMediaSender {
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
        self.broadcast_datagrams(&packets).await;
    }

    pub async fn send_audio_frame(&self, codec: MediaCodec, timestamp_us: u64, data: &[u8]) {
        let frame_id = self.audio_frame_id.fetch_add(1, Ordering::Relaxed) + 1;
        let packets = fragment_media_frame_default(
            MediaKind::Audio,
            codec,
            false,
            frame_id,
            timestamp_us,
            data,
        );
        self.broadcast_datagrams(&packets).await;
    }

    pub async fn broadcast_clipboard(&self, text: String) {
        let clients = self.clients.read().await;
        for client in clients.iter() {
            let mut tx = client.control_tx.lock().await;
            let _ = write_control(&mut tx, &ControlMessage::ClipboardText(text.clone())).await;
        }
    }

    async fn broadcast_datagrams(&self, packets: &[Bytes]) {
        let clients = self.clients.read().await;
        if clients.is_empty() {
            return;
        }
        for client in clients.iter() {
            for pkt in packets {
                if let Err(err) = client.conn.send_datagram(pkt.clone()) {
                    debug!("send_datagram error to {}: {err}", client.conn.remote_address());
                    break;
                }
            }
        }
    }
}

pub struct HostServer {
    endpoint: Endpoint,
    media_sender: HostMediaSender,
    events_rx: mpsc::Receiver<HostEvent>,
}

impl HostServer {
    pub fn bind(config: HostServerConfig) -> Result<Self> {
        let server_config = make_server_config()?;
        let endpoint = Endpoint::server(server_config, config.bind_addr)
            .with_context(|| format!("bind QUIC host on {}", config.bind_addr))?;

        let clients: Arc<RwLock<Vec<ActiveClient>>> = Arc::new(RwLock::new(Vec::new()));
        let (events_tx, events_rx) = mpsc::channel(512);

        let media_sender = HostMediaSender {
            clients: clients.clone(),
            video_frame_id: Arc::new(AtomicU32::new(0)),
            audio_frame_id: Arc::new(AtomicU32::new(0)),
        };

        let accept_endpoint = endpoint.clone();
        tokio::spawn(async move {
            info!("QUIC host listening on {}", config.bind_addr);
            while let Some(incoming) = accept_endpoint.accept().await {
                let cfg = config.clone();
                let clients_ref = clients.clone();
                let ev_tx = events_tx.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_incoming(incoming, cfg, clients_ref, ev_tx).await {
                        warn!("client session ended with error: {err:#}");
                    }
                });
            }
        });

        Ok(Self {
            endpoint,
            media_sender,
            events_rx,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn media_sender(&self) -> HostMediaSender {
        self.media_sender.clone()
    }

    pub async fn next_event(&mut self) -> Option<HostEvent> {
        self.events_rx.recv().await
    }

    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"host shutdown");
    }
}

async fn handle_incoming(
    incoming: quinn::Incoming,
    config: HostServerConfig,
    clients: Arc<RwLock<Vec<ActiveClient>>>,
    events_tx: mpsc::Sender<HostEvent>,
) -> Result<()> {
    let conn = incoming.await.context("accept QUIC connection")?;
    let peer_addr = conn.remote_address();
    let (mut send, mut recv) = conn.accept_bi().await.context("accept control stream")?;

    let first = read_control(&mut recv).await.context("read Hello")?;
    let hello = match first {
        ControlMessage::Hello(h) => h,
        other => {
            return Err(anyhow!("expected Hello, got {other:?}"));
        }
    };

    if hello.protocol_version != PROTOCOL_VERSION || hello.token != config.token {
        let ack = HelloAck {
            accepted: false,
            reason: Some("invalid protocol version or token".into()),
            host_name: config.host_name.clone(),
            width: config.width,
            height: config.height,
            fps: config.fps,
            video_codec: config.video_codec,
            audio_codec: config.audio_codec,
        };
        let _ = write_control(&mut send, &ControlMessage::HelloAck(ack)).await;
        conn.close(1u32.into(), b"unauthorized");
        return Err(anyhow!("rejected client {peer_addr}: bad token or version"));
    }

    let ack = HelloAck {
        accepted: true,
        reason: None,
        host_name: config.host_name.clone(),
        width: config.width,
        height: config.height,
        fps: config.fps,
        video_codec: config.video_codec,
        audio_codec: config.audio_codec,
    };
    write_control(&mut send, &ControlMessage::HelloAck(ack))
        .await
        .context("send HelloAck")?;

    let control_tx = Arc::new(Mutex::new(send));
    let conn_id = conn.stable_id();
    clients.write().await.push(ActiveClient {
        conn: conn.clone(),
        control_tx: control_tx.clone(),
    });

    info!("Client {} ({}) connected", hello.client_name, peer_addr);
    let _ = events_tx
        .send(HostEvent::ClientConnected {
            peer_addr,
            client_name: hello.client_name,
            profile: hello.profile,
        })
        .await;
    let _ = events_tx.send(HostEvent::RequestKeyFrame).await;

    loop {
        match read_control(&mut recv).await {
            Ok(ControlMessage::Input(input)) => {
                let _ = events_tx.try_send(HostEvent::Input(input));
            }
            Ok(ControlMessage::ClipboardText(text)) => {
                let _ = events_tx.send(HostEvent::ClipboardText(text)).await;
            }
            Ok(ControlMessage::RequestKeyFrame) => {
                let _ = events_tx.try_send(HostEvent::RequestKeyFrame);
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
                let mut tx = control_tx.lock().await;
                if write_control(&mut tx, &pong).await.is_err() {
                    break;
                }
            }
            Ok(ControlMessage::UpdateConfig {
                fps,
                bitrate_kbps,
                profile,
            }) => {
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
    let _ = events_tx
        .send(HostEvent::ClientDisconnected { peer_addr })
        .await;
    info!("Client {} disconnected", peer_addr);
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct ClientStats {
    pub rtt_us: u64,
    pub video_frames_received: u64,
    pub video_frames_dropped: u64,
    pub audio_frames_received: u64,
}

#[derive(Debug)]
pub enum ClientEvent {
    VideoFrame(ReassembledFrame),
    AudioFrame(ReassembledFrame),
    ClipboardText(String),
    Disconnected(String),
}

pub struct ClientSession {
    endpoint: Endpoint,
    conn: Connection,
    control_tx: Arc<Mutex<SendStream>>,
    pub ack: HelloAck,
    rtt_us: Arc<AtomicU64>,
    video_rx_count: Arc<AtomicU64>,
    video_drop_count: Arc<AtomicU64>,
    audio_rx_count: Arc<AtomicU64>,
    events_rx: mpsc::Receiver<ClientEvent>,
}

impl ClientSession {
    pub async fn connect(
        server_addr: SocketAddr,
        token: String,
        client_name: String,
        profile: StreamProfile,
    ) -> Result<Self> {
        let mut endpoint = Endpoint::client("0.0.0.0:0".parse().unwrap())?;
        endpoint.set_default_client_config(make_client_config()?);

        let conn = endpoint
            .connect(server_addr, "rcs.local")
            .context("start QUIC connect")?
            .await
            .with_context(|| format!("connect to host {server_addr}"))?;

        let (mut send, mut recv) = conn.open_bi().await.context("open control stream")?;

        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            token,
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
        write_control(&mut send, &ControlMessage::Hello(hello)).await?;

        let ack = match read_control(&mut recv).await? {
            ControlMessage::HelloAck(ack) => ack,
            other => return Err(anyhow!("unexpected handshake response: {other:?}")),
        };
        if !ack.accepted {
            return Err(anyhow!(
                "host rejected session: {}",
                ack.reason.unwrap_or_else(|| "unknown".into())
            ));
        }

        let control_tx = Arc::new(Mutex::new(send));
        let (events_tx, events_rx) = mpsc::channel(256);
        let rtt_us = Arc::new(AtomicU64::new(0));
        let video_rx_count = Arc::new(AtomicU64::new(0));
        let video_drop_count = Arc::new(AtomicU64::new(0));
        let audio_rx_count = Arc::new(AtomicU64::new(0));

        // Task 1: control stream receiver
        let ctrl_events = events_tx.clone();
        let ctrl_rtt = rtt_us.clone();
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
                    Ok(_) => {}
                    Err(err) => {
                        let _ = ctrl_events
                            .send(ClientEvent::Disconnected(err.to_string()))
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
            let mut consecutive_drops: u64 = 0;

            loop {
                match dg_conn.read_datagram().await {
                    Ok(datagram) => {
                        if datagram.is_empty() {
                            continue;
                        }
                        let kind_byte = datagram[0];
                        if kind_byte == MediaKind::Video as u8 {
                            if let Ok(res) = video_reassembler.push_datagram(datagram) {
                                if res.dropped_frames > 0 {
                                    v_drop.fetch_add(res.dropped_frames, Ordering::Relaxed);
                                    consecutive_drops += res.dropped_frames;
                                    if consecutive_drops >= 3 {
                                        consecutive_drops = 0;
                                        let mut tx = dg_ctrl.lock().await;
                                        let _ = write_control(&mut tx, &ControlMessage::RequestKeyFrame).await;
                                    }
                                }
                                if let Some(frame) = res.frame {
                                    consecutive_drops = 0;
                                    v_rx.fetch_add(1, Ordering::Relaxed);
                                    let _ = dg_events.try_send(ClientEvent::VideoFrame(frame));
                                }
                            }
                        } else if kind_byte == MediaKind::Audio as u8 {
                            if let Ok(res) = audio_reassembler.push_datagram(datagram) {
                                if let Some(frame) = res.frame {
                                    a_rx.fetch_add(1, Ordering::Relaxed);
                                    let _ = dg_events.try_send(ClientEvent::AudioFrame(frame));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let _ = dg_events
                            .send(ClientEvent::Disconnected(err.to_string()))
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
            rtt_us,
            video_rx_count,
            video_drop_count,
            audio_rx_count,
            events_rx,
        })
    }

    pub async fn send_input(&self, event: InputEvent) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::Input(event)).await
    }

    pub async fn request_keyframe(&self) -> Result<()> {
        let mut tx = self.control_tx.lock().await;
        write_control(&mut tx, &ControlMessage::RequestKeyFrame).await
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

    pub fn stats(&self) -> ClientStats {
        ClientStats {
            rtt_us: self.rtt_us.load(Ordering::Relaxed),
            video_frames_received: self.video_rx_count.load(Ordering::Relaxed),
            video_frames_dropped: self.video_drop_count.load(Ordering::Relaxed),
            audio_frames_received: self.audio_rx_count.load(Ordering::Relaxed),
        }
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"client disconnect");
        self.endpoint.close(0u32.into(), b"client shutdown");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loopback_quic_session_media_and_input() {
        let mut server = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "secret".into(),
            host_name: "test-host".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: Some(MediaCodec::PcmS16Le48kStereo),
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

        assert_eq!(client.ack.width, 1920);
        assert_eq!(client.ack.height, 1080);

        // Client -> Host input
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

        // Host -> Client fragmented video frame (multi-datagram)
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
}

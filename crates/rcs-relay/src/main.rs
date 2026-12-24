use anyhow::Result;
use clap::Parser;
use rcs_protocol::{
    decode_probe, decode_relay_data, decode_relay_reg, encode_probe_ack, PeerInfo, RelayMessage,
    RELAY_ROLE_CLIENT, RELAY_ROLE_HOST,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, info, warn};

#[derive(Parser, Debug)]
#[command(
    name = "rcs-relay",
    about = "RCS public signaling, STUN reflection, P2P hole-punch coordinator & UDP relay server"
)]
struct Args {
    /// TCP signaling & peer directory bind address
    #[arg(long, default_value = "0.0.0.0:29600")]
    bind: SocketAddr,
    /// UDP STUN probe & encrypted QUIC relay bind address
    #[arg(long, default_value = "0.0.0.0:29601")]
    udp_bind: SocketAddr,
    /// Shared access token for devices belonging to this deployment
    #[arg(long, default_value = "dev-secret")]
    token: String,
    /// Seconds before an inactive peer or relay session expires
    #[arg(long, default_value_t = 60)]
    ttl_secs: u64,
}

struct PeerEntry {
    info: PeerInfo,
    last_seen: Instant,
    push_tx: mpsc::UnboundedSender<RelayMessage>,
}

struct RelaySession {
    host_addr: Option<SocketAddr>,
    client_addr: Option<SocketAddr>,
    last_active: Instant,
}

type PeerMap = Arc<RwLock<HashMap<String, PeerEntry>>>;
type SessionMap = Arc<RwLock<HashMap<u64, RelaySession>>>;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let tcp_listener = TcpListener::bind(args.bind).await?;
    let udp_socket = Arc::new(UdpSocket::bind(args.udp_bind).await?);
    let relay_udp_port = udp_socket.local_addr()?.port();

    let peers: PeerMap = Arc::new(RwLock::new(HashMap::new()));
    let sessions: SessionMap = Arc::new(RwLock::new(HashMap::new()));
    let next_session_id = Arc::new(AtomicU64::new(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
            & 0xFFFF_FFFF,
    ));
    let ttl = Duration::from_secs(args.ttl_secs);

    info!(
        "rcs-relay ready | TCP signaling: {} | UDP STUN+Relay: {}",
        args.bind, args.udp_bind
    );

    // Task 1: UDP STUN probe + encrypted QUIC packet forwarder
    let udp_sock_rx = udp_socket.clone();
    let udp_sessions = sessions.clone();
    tokio::spawn(async move {
        run_udp_relay(udp_sock_rx, udp_sessions).await;
    });

    // Task 2: Periodic cleanup of stale peers and relay sessions
    let cleanup_peers = peers.clone();
    let cleanup_sessions = sessions.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            interval.tick().await;
            let now = Instant::now();
            cleanup_peers
                .write()
                .await
                .retain(|_, entry| now.duration_since(entry.last_seen) <= ttl);
            cleanup_sessions
                .write()
                .await
                .retain(|_, s| now.duration_since(s.last_active) <= Duration::from_secs(120));
        }
    });

    // Main loop: TCP signaling connections
    loop {
        let (socket, addr) = tcp_listener.accept().await?;
        let peers_ref = peers.clone();
        let sessions_ref = sessions.clone();
        let sid_gen = next_session_id.clone();
        let token = args.token.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_tcp_client(
                socket,
                addr,
                peers_ref,
                sessions_ref,
                sid_gen,
                token,
                relay_udp_port,
            )
            .await
            {
                debug!("signaling connection {addr} closed: {err:#}");
            }
        });
    }
}

async fn run_udp_relay(sock: Arc<UdpSocket>, sessions: SessionMap) {
    let mut buf = vec![0u8; 65535];
    loop {
        let (n, src) = match sock.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(err) => {
                warn!("UDP relay recv error: {err}");
                continue;
            }
        };
        let pkt = &buf[..n];

        // 1. STUN reflection probe
        if let Some(nonce) = decode_probe(pkt) {
            let ack = encode_probe_ack(nonce, src);
            let _ = sock.send_to(&ack, src).await;
            continue;
        }

        // 2. Relay endpoint registration
        if let Some((session_id, role)) = decode_relay_reg(pkt) {
            let mut map = sessions.write().await;
            let entry = map.entry(session_id).or_insert(RelaySession {
                host_addr: None,
                client_addr: None,
                last_active: Instant::now(),
            });
            entry.last_active = Instant::now();
            if role == RELAY_ROLE_HOST {
                entry.host_addr = Some(src);
            } else if role == RELAY_ROLE_CLIENT {
                entry.client_addr = Some(src);
            }
            debug!("Relay register session={session_id} role={role} addr={src}");
            continue;
        }

        // 3. Encrypted QUIC packet forwarding
        if let Some((session_id, role, _payload)) = decode_relay_data(pkt) {
            let target = {
                let mut map = sessions.write().await;
                let entry = map.entry(session_id).or_insert(RelaySession {
                    host_addr: None,
                    client_addr: None,
                    last_active: Instant::now(),
                });
                entry.last_active = Instant::now();
                if role == RELAY_ROLE_HOST {
                    entry.host_addr = Some(src);
                    entry.client_addr
                } else {
                    entry.client_addr = Some(src);
                    entry.host_addr
                }
            };
            if let Some(dst) = target {
                let _ = sock.send_to(pkt, dst).await;
            }
        }
    }
}

async fn write_msg<W: AsyncWriteExt + Unpin>(writer: &mut W, msg: &RelayMessage) -> Result<()> {
    let bytes = bincode::serialize(msg)?;
    let len = bytes.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&bytes).await?;
    Ok(())
}

async fn read_msg<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<RelayMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        anyhow::bail!("invalid relay message size: {len}");
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}

async fn handle_tcp_client(
    stream: TcpStream,
    peer_tcp_addr: SocketAddr,
    peers: PeerMap,
    sessions: SessionMap,
    next_session_id: Arc<AtomicU64>,
    expected_token: String,
    relay_udp_port: u16,
) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<RelayMessage>();

    let writer_task = tokio::spawn(async move {
        while let Some(msg) = push_rx.recv().await {
            if write_msg(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    let mut registered_device_id: Option<String> = None;

    loop {
        let msg = match read_msg(&mut reader).await {
            Ok(m) => m,
            Err(_) => break,
        };

        match msg {
            RelayMessage::RegisterHost { token, mut peer } => {
                if token != expected_token {
                    let _ = push_tx.send(RelayMessage::Registered {
                        accepted: false,
                        reason: Some("invalid token".into()),
                        relay_udp_port,
                    });
                    continue;
                }
                if peer.public_addr.is_none() {
                    // Fallback public IP hint from TCP socket if UDP probe hasn't completed yet
                    peer.public_addr = Some(format!("{}:{}", peer_tcp_addr.ip(), peer.quic_port));
                }
                info!(
                    "Host online: {} [{}] ({}) pub={:?}",
                    peer.name, peer.device_id, peer.platform, peer.public_addr
                );
                registered_device_id = Some(peer.device_id.clone());
                peers.write().await.insert(
                    peer.device_id.clone(),
                    PeerEntry {
                        info: peer,
                        last_seen: Instant::now(),
                        push_tx: push_tx.clone(),
                    },
                );
                let _ = push_tx.send(RelayMessage::Registered {
                    accepted: true,
                    reason: None,
                    relay_udp_port,
                });
            }
            RelayMessage::UpdatePeerAddr {
                device_id,
                public_addr,
                lan_addrs,
            } => {
                if let Some(entry) = peers.write().await.get_mut(&device_id) {
                    entry.last_seen = Instant::now();
                    if public_addr.is_some() {
                        entry.info.public_addr = public_addr;
                    }
                    if !lan_addrs.is_empty() {
                        entry.info.lan_addrs = lan_addrs;
                    }
                }
            }
            RelayMessage::Heartbeat { device_id } => {
                if let Some(entry) = peers.write().await.get_mut(&device_id) {
                    entry.last_seen = Instant::now();
                }
            }
            RelayMessage::ListPeers { token } => {
                if token != expected_token {
                    let _ = push_tx.send(RelayMessage::PeerList { peers: vec![] });
                    continue;
                }
                let list = peers
                    .read()
                    .await
                    .values()
                    .map(|e| e.info.clone())
                    .collect();
                let _ = push_tx.send(RelayMessage::PeerList { peers: list });
            }
            RelayMessage::RequestConnect {
                token,
                target_device_id,
                client_public_addr,
                client_lan_addrs,
            } => {
                if token != expected_token {
                    let _ = push_tx.send(RelayMessage::ConnectOffer {
                        accepted: false,
                        reason: Some("invalid token".into()),
                        session_id: 0,
                        host_public_addr: None,
                        host_lan_addrs: vec![],
                        relay_udp_port,
                    });
                    continue;
                }

                let target_entry = {
                    let map = peers.read().await;
                    map.get(&target_device_id)
                        .map(|e| (e.info.clone(), e.push_tx.clone()))
                };

                let Some((host_info, host_push_tx)) = target_entry else {
                    let _ = push_tx.send(RelayMessage::ConnectOffer {
                        accepted: false,
                        reason: Some(format!("device '{target_device_id}' is offline")),
                        session_id: 0,
                        host_public_addr: None,
                        host_lan_addrs: vec![],
                        relay_udp_port,
                    });
                    continue;
                };

                let session_id = next_session_id.fetch_add(1, Ordering::Relaxed) + 1;
                sessions.write().await.insert(
                    session_id,
                    RelaySession {
                        host_addr: None,
                        client_addr: None,
                        last_active: Instant::now(),
                    },
                );

                info!(
                    "Coordinating session {session_id}: {peer_tcp_addr} -> {} [{}]",
                    host_info.name, host_info.device_id
                );

                let _ = host_push_tx.send(RelayMessage::IncomingConnect {
                    session_id,
                    client_public_addr,
                    client_lan_addrs,
                    relay_udp_port,
                });

                let _ = push_tx.send(RelayMessage::ConnectOffer {
                    accepted: true,
                    reason: None,
                    session_id,
                    host_public_addr: host_info.public_addr,
                    host_lan_addrs: host_info.lan_addrs,
                    relay_udp_port,
                });
            }
            _ => {}
        }
    }

    if let Some(dev_id) = registered_device_id {
        peers.write().await.remove(&dev_id);
        info!("Host offline: {dev_id}");
    }
    writer_task.abort();
    Ok(())
}

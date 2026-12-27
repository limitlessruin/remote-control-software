use crate::relay_socket::RcsUdpSocket;
use anyhow::{anyhow, Context, Result};
use rcs_protocol::{PeerInfo, RelayMessage};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

pub async fn write_relay_msg<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &RelayMessage,
) -> Result<()> {
    let bytes = bincode::serialize(msg)?;
    let len = bytes.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&bytes).await?;
    Ok(())
}

pub async fn read_relay_msg<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<RelayMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        return Err(anyhow!("invalid relay message length: {len}"));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}

/// Resolves a `host:port` string (supporting DNS names or IP literals) to a `SocketAddr`.
pub async fn resolve_socket_addr(addr_str: &str) -> Result<SocketAddr> {
    #[cfg(target_os = "macos")]
    let addr_str = addr_str.split_once('@').map_or(addr_str, |(addr, _)| addr);
    if let Ok(sa) = addr_str.parse::<SocketAddr>() {
        return Ok(sa);
    }
    tokio::net::lookup_host(addr_str)
        .await
        .with_context(|| format!("resolve address '{addr_str}'"))?
        .next()
        .ok_or_else(|| anyhow!("no addresses resolved for '{addr_str}'"))
}

/// Queries the public relay server for all currently online devices sharing `token`.
pub async fn list_online_peers(relay_addr: &str, token: &str) -> Result<Vec<PeerInfo>> {
    let addr = resolve_socket_addr(relay_addr).await?;
    let mut stream = tokio::time::timeout(Duration::from_secs(5), connect_tcp(addr, relay_addr))
        .await
        .with_context(|| format!("连接信令服务器 {addr} 超时，请检查 TCP 路由与应用联网权限"))??;
    let _ = stream.set_nodelay(true);
    write_relay_msg(
        &mut stream,
        &RelayMessage::ListPeers {
            token: token.to_string(),
        },
    )
    .await?;
    match tokio::time::timeout(Duration::from_secs(5), read_relay_msg(&mut stream)).await?? {
        RelayMessage::PeerList { peers } => Ok(peers),
        other => Err(anyhow!("unexpected relay response: {other:?}")),
    }
}

#[derive(Debug, Clone)]
pub struct HostRelayRegistration {
    pub relay_addr: String,
    pub token: String,
    pub device_id: String,
    pub host_name: String,
    pub platform: String,
    pub lan_addrs: Vec<String>,
    pub quic_port: u16,
}

/// Background task maintaining a host's online registration, public NAT address probe,
/// and instant handling of incoming P2P hole-punch / relay fallback requests.
pub fn spawn_host_relay_agent(
    reg: HostRelayRegistration,
    udp_sock: Arc<RcsUdpSocket>,
    mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
    tokio::spawn(async move {
        loop {
            match run_host_relay_once(&reg, &udp_sock, &mut stop_rx).await {
                Ok(()) => break,
                Err(err) => {
                    warn!(
                        "Relay agent disconnected ({}): {err:#}; retrying in 5s",
                        reg.relay_addr
                    );
                    tokio::select! {
                        _ = &mut stop_rx => break,
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                }
            }
        }
        info!("Host relay agent stopped");
    });
}

async fn run_host_relay_once(
    reg: &HostRelayRegistration,
    udp_sock: &Arc<RcsUdpSocket>,
    stop_rx: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    let tcp_addr = resolve_socket_addr(&reg.relay_addr).await?;
    let mut stream = tokio::time::timeout(Duration::from_secs(6), connect_tcp(tcp_addr, &reg.relay_addr))
        .await
        .context("relay TCP connect timeout")??;
    let _ = stream.set_nodelay(true);

    let peer = PeerInfo {
        device_id: reg.device_id.clone(),
        name: reg.host_name.clone(),
        platform: reg.platform.clone(),
        lan_addrs: reg.lan_addrs.clone(),
        public_addr: None,
        quic_port: reg.quic_port,
    };

    write_relay_msg(
        &mut stream,
        &RelayMessage::RegisterHost {
            token: reg.token.clone(),
            peer,
        },
    )
    .await?;

    let registration = tokio::time::timeout(Duration::from_secs(6), read_relay_msg(&mut stream))
        .await.context("relay registration response timed out")??;
    let relay_udp_port = match registration {
        RelayMessage::Registered {
            accepted: true,
            relay_udp_port,
            ..
        } => relay_udp_port,
        RelayMessage::Registered {
            accepted: false,
            reason,
            ..
        } => {
            return Err(anyhow!(
                "relay rejected registration: {}",
                reason.unwrap_or_else(|| "unknown".into())
            ));
        }
        other => return Err(anyhow!("unexpected relay reply: {other:?}")),
    };

    let relay_udp_addr = SocketAddr::new(tcp_addr.ip(), relay_udp_port);
    info!(
        "Registered on public relay {} as {} [{}]",
        reg.relay_addr, reg.host_name, reg.device_id
    );

    // Probe our true external NAT-mapped UDP address through the live QUIC socket
    if let Ok(pub_addr) = udp_sock.probe_public_addr(relay_udp_addr).await {
        info!("Observed public QUIC UDP address via STUN: {pub_addr}");
        let _ = write_relay_msg(
            &mut stream,
            &RelayMessage::UpdatePeerAddr {
                device_id: reg.device_id.clone(),
                public_addr: Some(pub_addr.to_string()),
                lan_addrs: reg.lan_addrs.clone(),
            },
        )
        .await;
    }

    let (mut reader, mut writer) = stream.into_split();
    let mut hb = tokio::time::interval(Duration::from_secs(20));

    loop {
        // Keep partially received frames alive when a heartbeat wins the select.
        let message = read_relay_msg(&mut reader);
        tokio::pin!(message);
        loop {
            tokio::select! {
                _ = &mut *stop_rx => return Ok(()),
                _ = hb.tick() => {
                    write_relay_msg(
                        &mut writer,
                        &RelayMessage::Heartbeat {
                            device_id: reg.device_id.clone(),
                        },
                    )
                    .await?;
                }
                msg = &mut message => {
                    match msg? {
                        RelayMessage::IncomingConnect {
                            session_id,
                            client_public_addr,
                            client_lan_addrs,
                            relay_udp_port,
                        } => {
                            let r_udp = SocketAddr::new(tcp_addr.ip(), relay_udp_port);
                            let mut targets: Vec<SocketAddr> = Vec::new();
                            for s in client_lan_addrs {
                                if let Ok(sa) = s.parse::<SocketAddr>() {
                                    targets.push(sa);
                                }
                            }
                            if let Some(ps) = client_public_addr {
                                if let Ok(sa) = ps.parse::<SocketAddr>() {
                                    if !targets.contains(&sa) {
                                        targets.push(sa);
                                    }
                                }
                            }
                            debug!(
                                "Incoming session {session_id}: punching {:?} + arming relay {r_udp}",
                                targets
                            );
                            let sock_punch = udp_sock.clone();
                            tokio::spawn(async move {
                                // Register relay endpoint immediately so fallback is instant if P2P fails
                                sock_punch.register_relay_route(session_id, r_udp);
                                tokio::join!(
                                    sock_punch.send_relay_reg(session_id, r_udp),
                                    sock_punch.send_punch_burst(&targets, session_id)
                                );
                            });
                        }
                        _ => {}
                    }
                    break;
                }
            }
        }
    }
}

/// Discovers local non-loopback IPv4 addresses (LAN + Tailscale if present) formatted with `port`.
pub fn detect_lan_addrs(port: u16) -> Vec<String> {
    let mut addrs = Vec::new();
    for probe in ["8.8.8.8:80", "100.100.100.100:53"] {
        if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if s.connect(probe).is_ok() {
                if let Ok(local) = s.local_addr() {
                    if let IpAddr::V4(v4) = local.ip() {
                        if !v4.is_loopback() {
                            let formatted = format!("{v4}:{port}");
                            if !addrs.contains(&formatted) {
                                addrs.push(formatted);
                            }
                        }
                    }
                }
            }
        }
    }
    addrs
}

// A macOS relay may opt in to a specific IPv4 interface with host:port@interface.
// Only the app's sockets are affected. Never silently fall back to another interface.
#[cfg(target_os = "macos")]
pub(crate) fn bind_interface(socket: &impl std::os::fd::AsFd, relay: &str) -> std::io::Result<()> {
    use std::{ffi::CString, io, num::NonZeroU32};
    let Some((_, name)) = relay.trim().rsplit_once('@') else { return Ok(()) };
    let name = CString::new(name)?;
    // SAFETY: name is a live, NUL-terminated C string.
    let index = NonZeroU32::new(unsafe { libc::if_nametoindex(name.as_ptr()) })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "RCS 网络接口不存在"))?;
    socket2::SockRef::from(socket).bind_device_by_index_v4(Some(index))
}

pub(crate) async fn connect_tcp(addr: SocketAddr, relay: &str) -> std::io::Result<TcpStream> {
    #[cfg(target_os = "macos")]
    if relay.contains('@') {
        let socket = tokio::net::TcpSocket::new_v4()?;
        bind_interface(&socket, relay)?;
        return socket.connect(addr).await;
    }
    let _ = relay;
    TcpStream::connect(addr).await
}

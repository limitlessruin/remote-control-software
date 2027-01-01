use crate::relay_socket::RcsUdpSocket;
use crate::session::ConnectionRoute;
use anyhow::{anyhow, Context, Result};
use rcs_protocol::{PeerInfo, RelayMessage};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
    Ok(read_with_client_ip(reader).await?.0)
}

async fn read_with_client_ip<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<(RelayMessage, Option<IpAddr>)> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        return Err(anyhow!("invalid relay message length: {len}"));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(RelayMessage::from_bytes_with_client_ip(&buf)?)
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

/// How often the host re-probes its external NAT UDP address and keeps its mapping alive.
const PUBLIC_ADDR_REFRESH_INTERVAL: Duration = Duration::from_secs(25);

async fn run_host_relay_once(
    reg: &HostRelayRegistration,
    udp_sock: &Arc<RcsUdpSocket>,
    stop_rx: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    run_host_relay_once_with(reg, udp_sock, stop_rx, PUBLIC_ADDR_REFRESH_INTERVAL).await
}

async fn run_host_relay_once_with(
    reg: &HostRelayRegistration,
    udp_sock: &Arc<RcsUdpSocket>,
    stop_rx: &mut tokio::sync::oneshot::Receiver<()>,
    refresh_interval: Duration,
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
        lan_addrs: detect_lan_addrs(reg.quic_port, &reg.relay_addr, udp_sock.has_v6()),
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
    let mut last_public_addr: Option<SocketAddr> = None;
    let mut last_lan_addrs = detect_lan_addrs(reg.quic_port, &reg.relay_addr, udp_sock.has_v6());
    if let Ok(pub_addr) = udp_sock.probe_public_addr(relay_udp_addr).await {
        info!("Observed public QUIC UDP address via STUN: {pub_addr}");
        last_public_addr = Some(pub_addr);
        let _ = write_relay_msg(
            &mut stream,
            &RelayMessage::UpdatePeerAddr {
                device_id: reg.device_id.clone(),
                public_addr: Some(pub_addr.to_string()),
                lan_addrs: last_lan_addrs.clone(),
            },
        )
        .await;
    }

    let (mut reader, mut writer) = stream.into_split();
    let mut hb = tokio::time::interval(Duration::from_secs(20));
    let mut refresh = tokio::time::interval_at(
        tokio::time::Instant::now() + refresh_interval,
        refresh_interval,
    );
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (probe_tx, mut probe_rx) = tokio::sync::mpsc::channel::<Option<SocketAddr>>(1);
    let mut probe_in_flight = false;

    loop {
        // Keep partially received frames alive when a heartbeat wins the select.
        let message = read_with_client_ip(&mut reader);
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
                _ = refresh.tick() => {
                    if !probe_in_flight {
                        probe_in_flight = true;
                        let sock = udp_sock.clone();
                        let tx = probe_tx.clone();
                        tokio::spawn(async move {
                            let res = sock.probe_public_addr(relay_udp_addr).await.ok();
                            let _ = tx.send(res).await;
                        });
                    }
                }
                Some(probed) = probe_rx.recv() => {
                    probe_in_flight = false;
                    if let Some(pub_addr) = probed {
                        let lan_addrs = detect_lan_addrs(reg.quic_port, &reg.relay_addr, udp_sock.has_v6());
                        if Some(pub_addr) != last_public_addr || lan_addrs != last_lan_addrs {
                            info!("Updated public QUIC UDP address via STUN: {pub_addr}");
                            last_public_addr = Some(pub_addr);
                            last_lan_addrs = lan_addrs.clone();
                            write_relay_msg(
                                &mut writer,
                                &RelayMessage::UpdatePeerAddr {
                                    device_id: reg.device_id.clone(),
                                    public_addr: Some(pub_addr.to_string()),
                                    lan_addrs,
                                },
                            )
                            .await?;
                        }
                    }
                }
                msg = &mut message => {
                    let (msg, client_ip) = msg?;
                    match msg {
                        RelayMessage::IncomingConnect {
                            session_id,
                            client_public_addr,
                            client_lan_addrs,
                            relay_udp_port,
                        } => {
                            let r_udp = SocketAddr::new(tcp_addr.ip(), relay_udp_port);
                            let mut candidates: Vec<(SocketAddr, ConnectionRoute)> = Vec::new();
                            for s in client_lan_addrs {
                                if let Ok(sa) = s.parse::<SocketAddr>() {
                                    if sa.is_ipv4() {
                                        candidates.push((sa, ConnectionRoute::Direct));
                                    } else if udp_sock.has_v6() {
                                        candidates.push((sa, ConnectionRoute::P2pHolePunched));
                                    }
                                }
                            }
                            if let Some(ps) = client_public_addr {
                                if let Ok(sa) = ps.parse::<SocketAddr>() {
                                    if (sa.is_ipv4() || udp_sock.has_v6())
                                        && !candidates.iter().any(|(a, _)| *a == sa)
                                    {
                                        candidates.push((sa, ConnectionRoute::P2pHolePunched));
                                    }
                                }
                            }
                            let targets: Vec<SocketAddr> =
                                candidates.iter().map(|(a, _)| *a).collect();
                            debug!(
                                "Incoming session {session_id}: punching {:?} + arming relay {r_udp}",
                                targets
                            );
                            // Register immediately so the route and direct candidates are ready before QUIC arrives.
                            udp_sock.register_client_route_with_candidates(
                                session_id,
                                r_udp,
                                client_ip,
                                &candidates,
                            );
                            let sock_punch = udp_sock.clone();
                            tokio::spawn(async move {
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

/// More than one is normal: systems use temporary addresses besides the stable one.
const MAX_V6_ADDRS: usize = 4;

/// Addresses other devices may reach this one at, formatted with `port`: the local network first,
/// then other IPv4 networks such as Tailscale, then public IPv6. The route to the internet does not
/// tell them, because it leads to a proxy's virtual interface while one is running.
/// If `relay` names an interface, the sockets only work on that one.
pub fn detect_lan_addrs(port: u16, relay: &str, v6: bool) -> Vec<String> {
    let only = relay.trim().rsplit_once('@').map(|(_, name)| name).filter(|_| cfg!(target_os = "macos"));
    let mut v4: Vec<Ipv4Addr> = Vec::new();
    // The one the system sends from comes first, because the others may be about to expire.
    let mut public: Vec<Ipv6Addr> = if v6 { outgoing_v6(relay).into_iter().collect() } else { Vec::new() };
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if only.is_some_and(|name| name != interface.name) {
            continue;
        }
        match interface.ip() {
            IpAddr::V4(ip) if reachable_by_others(&interface.name, ip) => v4.push(ip),
            IpAddr::V6(ip) if v6 && is_public_v6(ip) => public.push(ip),
            _ => {}
        }
    }
    v4.sort_by_key(|ip| !ip.is_private());
    v4.dedup();
    let mut seen = std::collections::HashSet::new();
    public.retain(|ip| is_public_v6(*ip) && seen.insert(*ip));
    public.truncate(MAX_V6_ADDRS);
    let v4 = v4.into_iter().map(|ip| SocketAddr::new(ip.into(), port).to_string());
    v4.chain(public.into_iter().map(|ip| SocketAddr::new(ip.into(), port).to_string())).collect()
}

/// Sends nothing: connecting a UDP socket only selects its source address.
fn outgoing_v6(relay: &str) -> Option<Ipv6Addr> {
    let socket = std::net::UdpSocket::bind("[::]:0").ok()?;
    #[cfg(target_os = "macos")]
    bind_interface(&socket, relay, true).ok()?;
    let _ = relay;
    socket.connect("[2001:4860:4860::8888]:53").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V6(ip) => Some(ip),
        IpAddr::V4(_) => None,
    }
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments();
    // 2000::/3 without the addresses for documentation and the tunnels Teredo and 6to4.
    first[0] & 0xe000 == 0x2000 && first[0] != 0x2002 && !(first[0] == 0x2001 && matches!(first[1], 0 | 0xdb8))
}

fn reachable_by_others(interface: &str, ip: Ipv4Addr) -> bool {
    // Networks between this computer and its own virtual machines.
    let virtual_machines = ["bridge", "vmnet", "vEthernet"].iter().any(|p| interface.starts_with(p));
    // 198.18.0.0/15 is what proxies give their virtual interface.
    let proxy = ip.octets()[0] == 198 && ip.octets()[1] & 0xfe == 18;
    !(virtual_machines || proxy || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified())
}

// A macOS relay may opt in to a specific interface with host:port@interface.
// Only the app's sockets are affected. Never silently fall back to another interface.
#[cfg(target_os = "macos")]
pub(crate) fn bind_interface(socket: &impl std::os::fd::AsFd, relay: &str, v6: bool) -> std::io::Result<()> {
    use std::{ffi::CString, io, num::NonZeroU32};
    let Some((_, name)) = relay.trim().rsplit_once('@') else { return Ok(()) };
    let name = CString::new(name)?;
    // SAFETY: name is a live, NUL-terminated C string.
    let index = NonZeroU32::new(unsafe { libc::if_nametoindex(name.as_ptr()) })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "RCS 网络接口不存在"))?;
    let socket = socket2::SockRef::from(socket);
    if v6 {
        socket.bind_device_by_index_v6(Some(index))
    } else {
        socket.bind_device_by_index_v4(Some(index))
    }
}

pub(crate) async fn connect_tcp(addr: SocketAddr, relay: &str) -> std::io::Result<TcpStream> {
    #[cfg(target_os = "macos")]
    if relay.contains('@') {
        let socket = tokio::net::TcpSocket::new_v4()?;
        bind_interface(&socket, relay, false)?;
        return socket.connect(addr).await;
    }
    let _ = relay;
    TcpStream::connect(addr).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_useful_addresses_are_announced() {
        let ok = |name: &str, ip: &str| reachable_by_others(name, ip.parse().unwrap());
        assert!(ok("en0", "192.168.1.173"));
        assert!(ok("utun5", "100.99.47.98"));
        assert!(!ok("utun8", "198.18.0.1"));
        assert!(!ok("utun8", "198.19.0.1"));
        assert!(!ok("bridge100", "10.211.55.2"));
        assert!(!ok("en8", "169.254.134.168"));
        assert!(!ok("lo0", "127.0.0.1"));
    }

    #[test]
    fn only_public_ipv6_addresses_are_announced() {
        let public = |ip: &str| is_public_v6(ip.parse().unwrap());
        assert!(public("240e:383::1"));
        for ip in ["::1", "fe80::1", "fd7a:115c::1", "fdfe:dcba:9876::1", "2001:db8::1", "2001::1", "2002::1"] {
            assert!(!public(ip), "{ip}");
        }
    }

    #[tokio::test]
    async fn host_refreshes_public_udp_addr_when_nat_mapping_changes() {
        use rcs_protocol::{decode_probe, encode_probe_ack};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp_addr = tcp.local_addr().unwrap();
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_port = udp.local_addr().unwrap().port();

        let first: SocketAddr = "203.0.113.10:40001".parse().unwrap();
        let second: SocketAddr = "203.0.113.10:40002".parse().unwrap();
        let probes = Arc::new(AtomicUsize::new(0));
        let probes_udp = probes.clone();
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, src)) = udp.recv_from(&mut buf).await {
                if let Some(nonce) = decode_probe(&buf[..n]) {
                    let observed = if probes_udp.fetch_add(1, Ordering::Relaxed) == 0 {
                        first
                    } else {
                        second
                    };
                    let _ = udp.send_to(&encode_probe_ack(nonce, observed), src).await;
                }
            }
        });

        let (updates_tx, mut updates_rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
        let tcp_task = tokio::spawn(async move {
            let (mut stream, _) = tcp.accept().await.unwrap();
            let msg = read_relay_msg(&mut stream).await.unwrap();
            assert!(matches!(msg, RelayMessage::RegisterHost { .. }));
            write_relay_msg(
                &mut stream,
                &RelayMessage::Registered { accepted: true, reason: None, relay_udp_port: udp_port },
            )
            .await
            .unwrap();
            while let Ok(msg) = read_relay_msg(&mut stream).await {
                if let RelayMessage::UpdatePeerAddr { public_addr, .. } = msg {
                    let _ = updates_tx.send(public_addr);
                }
            }
        });

        let sock = crate::relay_socket::make_host_socket("127.0.0.1:0".parse().unwrap(), "", false).unwrap();
        let quic_port = sock.local_addr_direct().unwrap().port();
        // Quinn endpoint polls `poll_recv` so `probe_public_addr` receives STUN replies.
        let _ep = quinn::Endpoint::new_with_abstract_socket(
            quinn::EndpointConfig::default(),
            Some(crate::tls::make_server_config().unwrap()),
            sock.clone(),
            Arc::new(quinn::TokioRuntime),
        )
        .unwrap();

        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
        let reg = HostRelayRegistration {
            relay_addr: tcp_addr.to_string(),
            token: "t".into(),
            device_id: "h1".into(),
            host_name: "h".into(),
            platform: "test".into(),
            quic_port,
        };
        let agent = tokio::spawn(async move {
            let _ = run_host_relay_once_with(&reg, &sock, &mut stop_rx, Duration::from_millis(120)).await;
        });

        let u1 = tokio::time::timeout(Duration::from_secs(3), updates_rx.recv()).await.unwrap().unwrap();
        assert_eq!(u1.as_deref(), Some("203.0.113.10:40001"));
        let u2 = tokio::time::timeout(Duration::from_secs(3), updates_rx.recv()).await.unwrap().unwrap();
        assert_eq!(u2.as_deref(), Some("203.0.113.10:40002"));

        let _ = stop_tx.send(());
        let _ = agent.await;
        tcp_task.abort();
        udp_task.abort();
    }
}

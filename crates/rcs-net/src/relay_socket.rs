use anyhow::{anyhow, Result};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use rcs_protocol::{
    decode_probe_ack, decode_relay_data, encode_probe, encode_punch, encode_relay_data,
    encode_relay_reg, is_rcs_udp_control, RELAY_ROLE_CLIENT, RELAY_ROLE_HOST,
};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::oneshot;

/// Deterministically maps a relay `session_id` to a unique loopback-only virtual SocketAddr
/// (`127.255.x.y:port`) so Quinn treats each relayed peer as a distinct standard endpoint.
pub fn virtual_addr_for_session(session_id: u64) -> SocketAddr {
    let b2 = ((session_id >> 24) & 0xFF) as u8;
    let b3 = ((session_id >> 16) & 0xFF) as u8;
    let port = ((session_id & 0xFFFF) as u16).max(1024);
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 255, b2, b3)), port)
}

fn is_virtual_relay_addr(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            oct[0] == 127 && oct[1] == 255
        }
        IpAddr::V6(_) => false,
    }
}

#[derive(Clone, Copy, Debug)]
struct RelayRoute {
    session_id: u64,
    local_role: u8,
    relay_udp_addr: SocketAddr,
}

/// Multiplexed UDP socket for Quinn that transparently supports:
/// 1. Direct LAN / Tailscale / P2P hole-punched QUIC traffic (zero overhead)
/// 2. STUN public-address reflection probes on the exact same UDP port
/// 3. Encrypted QUIC-over-UDP relay fallback via virtual addresses
pub struct RcsUdpSocket {
    inner: Arc<UdpSocket>,
    local_role: u8,
    routes: RwLock<HashMap<SocketAddr, RelayRoute>>,
    probe_waiters: Mutex<HashMap<u64, oneshot::Sender<SocketAddr>>>,
    next_nonce: AtomicU64,
}

impl fmt::Debug for RcsUdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RcsUdpSocket")
            .field("local_addr", &self.inner.local_addr())
            .field("local_role", &self.local_role)
            .finish()
    }
}

impl RcsUdpSocket {
    pub fn bind(bind_addr: SocketAddr, local_role: u8) -> io::Result<Arc<Self>> {
        let std_sock = std::net::UdpSocket::bind(bind_addr)?;
        std_sock.set_nonblocking(true)?;
        let inner = UdpSocket::from_std(std_sock)?;
        Ok(Arc::new(Self {
            inner: Arc::new(inner),
            local_role,
            routes: RwLock::new(HashMap::new()),
            probe_waiters: Mutex::new(HashMap::new()),
            next_nonce: AtomicU64::new(1),
        }))
    }

    #[cfg(target_os = "macos")]
    pub fn bind_interface(&self, relay: &str) -> io::Result<()> {
        crate::relay_client::bind_interface(self.inner.as_ref(), relay)
    }

    pub fn local_addr_direct(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// Registers a relayed session and returns its virtual `SocketAddr` for Quinn.
    pub fn register_relay_route(
        &self,
        session_id: u64,
        relay_udp_addr: SocketAddr,
    ) -> SocketAddr {
        let vaddr = virtual_addr_for_session(session_id);
        let route = RelayRoute {
            session_id,
            local_role: self.local_role,
            relay_udp_addr,
        };
        if let Ok(mut map) = self.routes.write() {
            map.insert(vaddr, route);
        }
        let reg = encode_relay_reg(session_id, self.local_role);
        let _ = self.inner.try_send_to(&reg, relay_udp_addr);
        vaddr
    }

    /// Sends UDP NAT hole-punching packets from the exact QUIC socket toward candidate peer addresses.
    pub async fn send_punch_burst(&self, targets: &[SocketAddr], session_id: u64) {
        if targets.is_empty() {
            return;
        }
        let pkt = encode_punch(session_id);
        for _ in 0..5 {
            for &dst in targets {
                let _ = self.inner.send_to(&pkt, dst).await;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    /// Sends keepalive registration packets to the relay server so it learns our NAT port immediately.
    pub async fn send_relay_reg(&self, session_id: u64, relay_udp_addr: SocketAddr) {
        let reg = encode_relay_reg(session_id, self.local_role);
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let _ = self.inner.send_to(&reg, relay_udp_addr).await;
        }
    }

    /// Probes our external NAT-mapped UDP address using the exact same QUIC socket.
    /// Requires the Quinn endpoint (which polls `poll_recv`) to already be running.
    pub async fn probe_public_addr(&self, relay_udp_addr: SocketAddr) -> Result<SocketAddr> {
        let nonce = self.next_nonce.fetch_add(1, Ordering::Relaxed)
            ^ (crate::now_micros().wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (tx, mut rx) = oneshot::channel();
        self.probe_waiters.lock().unwrap().insert(nonce, tx);

        let pkt = encode_probe(nonce);
        for _ in 0..4 {
            let _ = self.inner.send_to(&pkt, relay_udp_addr).await;
            match tokio::time::timeout(Duration::from_millis(350), &mut rx).await {
                Ok(Ok(addr)) => return Ok(addr),
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
        self.probe_waiters.lock().unwrap().remove(&nonce);
        Err(anyhow!(
            "UDP STUN probe timed out against {relay_udp_addr}"
        ))
    }
}

struct TokioUdpPoller {
    sock: Arc<UdpSocket>,
}

impl fmt::Debug for TokioUdpPoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioUdpPoller").finish()
    }
}

impl UdpPoller for TokioUdpPoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        self.sock.poll_send_ready(cx)
    }
}

impl AsyncUdpSocket for RcsUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(TokioUdpPoller {
            sock: self.inner.clone(),
        })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        let dst = transmit.destination;
        if is_virtual_relay_addr(dst) {
            let route = self
                .routes
                .read()
                .ok()
                .and_then(|m| m.get(&dst).copied());
            if let Some(r) = route {
                let wrapped = encode_relay_data(r.session_id, r.local_role, transmit.contents);
                self.inner.try_send_to(&wrapped, r.relay_udp_addr)?;
                return Ok(());
            }
            return Ok(());
        }
        self.inner.try_send_to(transmit.contents, dst)?;
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        if bufs.is_empty() || meta.is_empty() {
            return Poll::Ready(Ok(0));
        }

        let mut scratch = [0u8; 65535];
        loop {
            let mut rbuf = ReadBuf::new(&mut scratch);
            match self.inner.poll_recv_from(cx, &mut rbuf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => {
                    // On Windows, ICMP port-unreachable causes WSAECONNRESET (10054) on UDP recv; ignore and retry.
                    #[cfg(windows)]
                    if err.raw_os_error() == Some(10054) {
                        continue;
                    }
                    return Poll::Ready(Err(err));
                }
                Poll::Ready(Ok(src)) => {
                    let pkt = rbuf.filled();
                    if pkt.is_empty() {
                        continue;
                    }

                    // Intercept RCS UDP control packets (first byte == 0x01, never collides with QUIC)
                    if is_rcs_udp_control(pkt) {
                        if let Some((nonce, observed)) = decode_probe_ack(pkt) {
                            if let Some(tx) = self.probe_waiters.lock().unwrap().remove(&nonce) {
                                let _ = tx.send(observed);
                            }
                            continue;
                        }
                        if let Some((session_id, _sender_role, payload)) = decode_relay_data(pkt) {
                            let vaddr = virtual_addr_for_session(session_id);
                            if let Ok(mut map) = self.routes.write() {
                                map.entry(vaddr).or_insert(RelayRoute {
                                    session_id,
                                    local_role: self.local_role,
                                    relay_udp_addr: src,
                                });
                            }
                            let copy_len = payload.len().min(bufs[0].len());
                            bufs[0][..copy_len].copy_from_slice(&payload[..copy_len]);
                            meta[0] = RecvMeta {
                                addr: vaddr,
                                len: copy_len,
                                stride: copy_len,
                                ecn: None,
                                dst_ip: None,
                            };
                            return Poll::Ready(Ok(1));
                        }
                        // Punch / Probe / Reg packets are silently consumed after waking NAT state
                        continue;
                    }

                    // Normal direct/P2P QUIC datagram
                    let copy_len = pkt.len().min(bufs[0].len());
                    bufs[0][..copy_len].copy_from_slice(&pkt[..copy_len]);
                    meta[0] = RecvMeta {
                        addr: src,
                        len: copy_len,
                        stride: copy_len,
                        ecn: None,
                        dst_ip: None,
                    };
                    return Poll::Ready(Ok(1));
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        1
    }

    fn max_receive_segments(&self) -> usize {
        1
    }

    fn may_fragment(&self) -> bool {
        false
    }
}

pub fn make_host_socket(bind_addr: SocketAddr) -> io::Result<Arc<RcsUdpSocket>> {
    RcsUdpSocket::bind(bind_addr, RELAY_ROLE_HOST)
}

pub fn make_client_socket() -> io::Result<Arc<RcsUdpSocket>> {
    RcsUdpSocket::bind("0.0.0.0:0".parse().unwrap(), RELAY_ROLE_CLIENT)
}

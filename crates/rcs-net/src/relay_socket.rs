use crate::direct_path::{
    decode_direct_ack, decode_direct_data, decode_direct_probe, encode_direct_data,
    encode_direct_data_into, DirectPath, ProbeReply, TokenBucket,
};
use crate::session::ConnectionRoute;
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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};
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

pub(crate) fn is_virtual_relay_addr(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            oct[0] == 127 && oct[1] == 255
        }
        IpAddr::V6(_) => false,
    }
}

#[derive(Clone)]
struct RelayRoute {
    session_id: u64,
    local_role: u8,
    relay_udp_addr: SocketAddr,
    /// Where the relay says the client is. Only from the connection to the configured relay.
    client_ip: Option<IpAddr>,
    direct: Option<Arc<DirectPath>>,
}

/// More than a host has sessions. The relay can announce new ones without end.
const MAX_REGISTERED_ROUTES: usize = 1024;
/// Anybody can create these by sending a packet, so they never take the place of registered ones.
const MAX_DISCOVERED_ROUTES: usize = 256;

type RouteMap = HashMap<SocketAddr, (RelayRoute, u64)>;

/// Relayed sessions by virtual address, each with the time of its last packet.
#[derive(Default)]
struct Routes {
    registered: RouteMap,
    /// From packets that arrived without registration, or before it.
    discovered: RouteMap,
    /// Counts packets, which is enough to order them.
    time: u64,
}

impl Routes {
    fn get(&self, vaddr: &SocketAddr) -> Option<RelayRoute> {
        self.registered
            .get(vaddr)
            .or_else(|| self.discovered.get(vaddr))
            .map(|(route, _)| route.clone())
    }

    fn get_registered(&self, vaddr: &SocketAddr) -> Option<RelayRoute> {
        self.registered.get(vaddr).map(|(route, _)| route.clone())
    }

    fn register(&mut self, vaddr: SocketAddr, route: RelayRoute) {
        self.time += 1;
        self.discovered.remove(&vaddr);
        insert_bounded(&mut self.registered, MAX_REGISTERED_ROUTES, vaddr, (route, self.time));
    }

    /// Notes that a packet arrived that claims to belong to `route`. Returns whether it does.
    fn receive(&mut self, vaddr: SocketAddr, route: RelayRoute) -> bool {
        self.time += 1;
        let known = match self.registered.get_mut(&vaddr) {
            Some(known) => Some(known),
            None => self.discovered.get_mut(&vaddr),
        };
        match known {
            // Packets from elsewhere would count as those of the client.
            Some((known, last_used)) => {
                let genuine = known.relay_udp_addr == route.relay_udp_addr;
                if genuine {
                    *last_used = self.time;
                }
                genuine
            }
            None => {
                insert_bounded(&mut self.discovered, MAX_DISCOVERED_ROUTES, vaddr, (route, self.time));
                true
            }
        }
    }
}

/// Replaces the entry unused for longest if there are already `max`.
fn insert_bounded(map: &mut RouteMap, max: usize, vaddr: SocketAddr, entry: (RelayRoute, u64)) {
    if map.len() >= max && !map.contains_key(&vaddr) {
        let oldest = map.iter().min_by_key(|(_, (_, last_used))| *last_used).map(|(vaddr, _)| *vaddr);
        if let Some(oldest) = oldest {
            map.remove(&oldest);
        }
    }
    map.insert(vaddr, entry);
}

/// Multiplexed UDP socket for Quinn that transparently supports:
/// 1. Direct LAN / Tailscale / P2P hole-punched QUIC traffic (zero overhead)
/// 2. STUN public-address reflection probes on the exact same UDP port
/// 3. Encrypted QUIC-over-UDP relay fallback via virtual addresses
pub struct RcsUdpSocket {
    inner: Arc<UdpSocket>,
    /// Separate from `inner`, so a device without IPv6 works as before.
    v6: Option<Arc<UdpSocket>>,
    local_role: u8,
    routes: RwLock<Routes>,
    probe_waiters: Mutex<HashMap<u64, oneshot::Sender<SocketAddr>>>,
    next_nonce: AtomicU64,
    answer_limiter: Mutex<TokenBucket>,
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
    /// With `v6`, the same port is also opened for IPv6 if the system can.
    pub fn bind(bind_addr: SocketAddr, relay: &str, v6: bool, local_role: u8) -> io::Result<Arc<Self>> {
        let std_sock = std::net::UdpSocket::bind(bind_addr)?;
        std_sock.set_nonblocking(true)?;
        #[cfg(target_os = "macos")]
        crate::relay_client::bind_interface(&std_sock, relay, false)?;
        let port = std_sock.local_addr()?.port();
        let inner = UdpSocket::from_std(std_sock)?;
        let v6 = if v6 && bind_addr.is_ipv4() {
            let all = bind_addr.ip().is_unspecified();
            bind_v6(if all { Ipv6Addr::UNSPECIFIED } else { Ipv6Addr::LOCALHOST }, port, relay)
                .inspect_err(|err| tracing::info!("IPv6 is not available: {err}"))
                .ok()
                .map(Arc::new)
        } else {
            None
        };
        Ok(Arc::new(Self {
            inner: Arc::new(inner),
            v6,
            local_role,
            routes: RwLock::default(),
            probe_waiters: Mutex::new(HashMap::new()),
            next_nonce: AtomicU64::new(1),
            answer_limiter: Mutex::new(TokenBucket::new(32.0, 64.0, Instant::now())),
        }))
    }

    fn send_raw_try(&self, dst: SocketAddr, pkt: &[u8]) -> io::Result<()> {
        self.socket_for(dst)?.try_send_to(pkt, dst)?;
        Ok(())
    }

    fn allow_global_answer(&self) -> bool {
        self.answer_limiter
            .lock()
            .is_ok_and(|mut lim| lim.allow(Instant::now()))
    }

    pub fn has_v6(&self) -> bool {
        self.v6.is_some()
    }

    fn socket_for(&self, dst: SocketAddr) -> io::Result<&UdpSocket> {
        match &self.v6 {
            _ if dst.is_ipv4() => Ok(&self.inner),
            Some(v6) => Ok(v6),
            None => Err(io::ErrorKind::AddrNotAvailable.into()),
        }
    }

    /// Quinn wants all addresses of an endpoint that can use IPv6 in its form.
    fn for_quinn(&self, addr: SocketAddr) -> SocketAddr {
        match addr.ip() {
            IpAddr::V4(ip) if self.has_v6() => SocketAddr::new(ip.to_ipv6_mapped().into(), addr.port()),
            _ => addr,
        }
    }

    pub fn local_addr_direct(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// Where the packets of a Quinn peer really come from. Each relayed session has a virtual
    /// address of its own. Older relays do not tell where the client is, so there those sessions
    /// count as the relay. Without registration they count as whoever sent the packets.
    pub(crate) fn source_ip(&self, peer: SocketAddr) -> IpAddr {
        let peer = canonical(peer);
        let route = self.routes.read().ok().and_then(|routes| routes.get(&peer));
        route.map_or(peer.ip(), |route| route.client_ip.unwrap_or(route.relay_udp_addr.ip()))
    }

    /// Registers a relayed session and returns its virtual `SocketAddr` for Quinn.
    pub fn register_relay_route(
        &self,
        session_id: u64,
        relay_udp_addr: SocketAddr,
    ) -> SocketAddr {
        self.register_client_route_with_candidates(session_id, relay_udp_addr, None, &[])
    }

    /// Registers a relayed session along with direct candidates for background probing.
    pub(crate) fn register_relay_route_with_candidates(
        &self,
        session_id: u64,
        relay_udp_addr: SocketAddr,
        candidates: &[(SocketAddr, ConnectionRoute)],
    ) -> SocketAddr {
        self.register_client_route_with_candidates(session_id, relay_udp_addr, None, candidates)
    }

    /// For a host that the relay told about a client.
    #[cfg(test)]
    pub(crate) fn register_client_route(
        &self,
        session_id: u64,
        relay_udp_addr: SocketAddr,
        client_ip: Option<IpAddr>,
    ) -> SocketAddr {
        self.register_client_route_with_candidates(session_id, relay_udp_addr, client_ip, &[])
    }

    pub(crate) fn register_client_route_with_candidates(
        &self,
        session_id: u64,
        relay_udp_addr: SocketAddr,
        client_ip: Option<IpAddr>,
        candidates: &[(SocketAddr, ConnectionRoute)],
    ) -> SocketAddr {
        let vaddr = virtual_addr_for_session(session_id);
        let direct = Arc::new(DirectPath::new(
            session_id,
            self.local_role,
            self.has_v6(),
            candidates,
        ));
        let route = RelayRoute {
            session_id,
            local_role: self.local_role,
            relay_udp_addr,
            client_ip,
            direct: Some(direct),
        };
        if let Ok(mut map) = self.routes.write() {
            map.register(vaddr, route);
        }
        let reg = encode_relay_reg(session_id, self.local_role);
        let _ = self.inner.try_send_to(&reg, relay_udp_addr);
        vaddr
    }

    /// Starts background direct-path probing and failover for an established relayed connection.
    /// Does nothing for direct (non-virtual) connections or unregistered sessions.
    pub(crate) fn start_direct_upgrade(
        self: &Arc<Self>,
        peer_addr: SocketAddr,
        conn: quinn::Connection,
    ) {
        let vaddr = canonical(peer_addr);
        if !is_virtual_relay_addr(vaddr) {
            return;
        }
        let Some(route) = self.routes.read().ok().and_then(|m| m.get_registered(&vaddr)) else {
            return;
        };
        let Some(direct) = route.direct else {
            return;
        };
        direct.enable();
        let sock = self.clone();
        let relay_udp_addr = route.relay_udp_addr;
        tokio::spawn(async move {
            let closed = conn.closed();
            tokio::pin!(closed);
            loop {
                let actions = direct.tick();
                for (dst, pkt) in actions.probes {
                    let _ = sock.send_raw_try(dst, &pkt);
                }
                if actions.send_relay_reg {
                    let reg = encode_relay_reg(direct.session_id(), sock.local_role);
                    let _ = sock.inner.try_send_to(&reg, relay_udp_addr);
                }
                tokio::select! {
                    _ = &mut closed => break,
                    _ = direct.wake.notified() => {}
                    _ = tokio::time::sleep_until(actions.next_wake.into()) => {}
                }
            }
            direct.disable();
        });
    }

    /// Live transport route currently used for a registered virtual address.
    pub(crate) fn active_route(&self, vaddr: SocketAddr) -> Option<ConnectionRoute> {
        let vaddr = canonical(vaddr);
        let direct = self
            .routes
            .read()
            .ok()
            .and_then(|m| m.get_registered(&vaddr))
            .and_then(|r| r.direct)?;
        Some(direct.active_route())
    }

    /// Sends UDP NAT hole-punching packets from the exact QUIC socket toward candidate peer addresses.
    pub async fn send_punch_burst(&self, targets: &[SocketAddr], session_id: u64) {
        if targets.is_empty() {
            return;
        }
        let pkt = encode_punch(session_id);
        for _ in 0..5 {
            for &dst in targets {
                if let Ok(socket) = self.socket_for(dst) {
                    let _ = socket.send_to(&pkt, dst).await;
                }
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
    v6: Option<Arc<UdpSocket>>,
}

impl fmt::Debug for TokioUdpPoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioUdpPoller").finish()
    }
}

impl UdpPoller for TokioUdpPoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        // It is not known here which one the next packet needs.
        ready!(self.sock.poll_send_ready(cx))?;
        match &self.v6 {
            Some(v6) => v6.poll_send_ready(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl AsyncUdpSocket for RcsUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(TokioUdpPoller {
            sock: self.inner.clone(),
            v6: self.v6.clone(),
        })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        let dst = canonical(transmit.destination);
        if is_virtual_relay_addr(dst) {
            let route = self
                .routes
                .read()
                .ok()
                .and_then(|m| m.get(&dst));
            if let Some(r) = route {
                if let Some((direct_addr, _)) = r.direct.as_ref().and_then(|d| d.tx_target()) {
                    let mut stack = [0u8; 2048];
                    let res = if let Some(pkt) = encode_direct_data_into(
                        r.session_id,
                        r.local_role,
                        transmit.contents,
                        &mut stack,
                    ) {
                        self.send_raw_try(direct_addr, pkt)
                    } else {
                        let pkt = encode_direct_data(r.session_id, r.local_role, transmit.contents);
                        self.send_raw_try(direct_addr, &pkt)
                    };
                    match res {
                        Ok(()) => return Ok(()),
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Err(err),
                        Err(_) => {
                            // Direct path interface failed (e.g. ENETUNREACH); fall back to relay.
                        }
                    }
                }
                let wrapped = encode_relay_data(r.session_id, r.local_role, transmit.contents);
                self.inner.try_send_to(&wrapped, r.relay_udp_addr)?;
                return Ok(());
            }
            return Ok(());
        }
        self.socket_for(dst)?.try_send_to(transmit.contents, dst)?;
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
            let received = match (self.inner.poll_recv_from(cx, &mut rbuf), &self.v6) {
                (Poll::Pending, Some(v6)) => v6.poll_recv_from(cx, &mut rbuf),
                (received, _) => received,
            };
            match received {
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
                        if let Some((session_id, sender_role, payload)) = decode_direct_data(pkt) {
                            let vaddr = virtual_addr_for_session(session_id);
                            let direct = self
                                .routes
                                .read()
                                .ok()
                                .and_then(|routes| routes.get_registered(&vaddr))
                                .and_then(|route| route.direct);
                            if direct.is_some_and(|d| d.accept_direct_data(canonical(src), sender_role)) {
                                let copy_len = payload.len().min(bufs[0].len());
                                bufs[0][..copy_len].copy_from_slice(&payload[..copy_len]);
                                meta[0] = RecvMeta {
                                    addr: self.for_quinn(vaddr),
                                    len: copy_len,
                                    stride: copy_len,
                                    ecn: None,
                                    dst_ip: None,
                                };
                                return Poll::Ready(Ok(1));
                            }
                            continue;
                        }
                        if let Some((session_id, sender_role, flags, nonce)) = decode_direct_probe(pkt) {
                            let vaddr = virtual_addr_for_session(session_id);
                            let direct = self
                                .routes
                                .read()
                                .ok()
                                .and_then(|routes| routes.get_registered(&vaddr))
                                .and_then(|route| route.direct);
                            if let Some(direct) = direct {
                                let src = canonical(src);
                                if let ProbeReply::Respond { ack, reverse_probe, wake } =
                                    direct.handle_probe(src, sender_role, flags, nonce, || {
                                        self.allow_global_answer()
                                    })
                                {
                                    let _ = self.send_raw_try(src, &ack);
                                    if let Some(rev) = reverse_probe {
                                        let _ = self.send_raw_try(src, &rev);
                                    }
                                    if wake {
                                        direct.wake.notify_one();
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some((session_id, sender_role, flags, nonce)) = decode_direct_ack(pkt) {
                            let vaddr = virtual_addr_for_session(session_id);
                            let direct = self
                                .routes
                                .read()
                                .ok()
                                .and_then(|routes| routes.get_registered(&vaddr))
                                .and_then(|route| route.direct);
                            if let Some(direct) = direct {
                                direct.handle_ack(canonical(src), sender_role, flags, nonce);
                            }
                            continue;
                        }
                        if let Some((session_id, _sender_role, payload)) = decode_relay_data(pkt) {
                            let vaddr = virtual_addr_for_session(session_id);
                            let route = RelayRoute {
                                session_id,
                                local_role: self.local_role,
                                relay_udp_addr: src,
                                client_ip: None,
                                direct: None,
                            };
                            if !self.routes.write().is_ok_and(|mut routes| routes.receive(vaddr, route)) {
                                continue;
                            }
                            let copy_len = payload.len().min(bufs[0].len());
                            bufs[0][..copy_len].copy_from_slice(&payload[..copy_len]);
                            meta[0] = RecvMeta {
                                addr: self.for_quinn(vaddr),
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
                        addr: self.for_quinn(src),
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
        // Quinn takes from this whether it may use IPv6.
        self.v6.as_ref().unwrap_or(&self.inner).local_addr()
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

/// The form of an address without Quinn's IPv6 notation of IPv4 addresses.
pub(crate) fn canonical(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
}

fn bind_v6(ip: Ipv6Addr, port: u16, relay: &str) -> io::Result<UdpSocket> {
    let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::DGRAM, None)?;
    // IPv4 has its own socket on the same port.
    socket.set_only_v6(true)?;
    socket.set_nonblocking(true)?;
    #[cfg(target_os = "macos")]
    crate::relay_client::bind_interface(&socket, relay, true)?;
    let _ = relay;
    socket.bind(&SocketAddr::from((ip, port)).into())?;
    UdpSocket::from_std(socket.into())
}

pub fn make_host_socket(bind_addr: SocketAddr, relay: &str, v6: bool) -> io::Result<Arc<RcsUdpSocket>> {
    RcsUdpSocket::bind(bind_addr, relay, v6, RELAY_ROLE_HOST)
}

pub fn make_client_socket(relay: &str) -> io::Result<Arc<RcsUdpSocket>> {
    RcsUdpSocket::bind("0.0.0.0:0".parse().unwrap(), relay, true, RELAY_ROLE_CLIENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(session_id: u64, from: &str) -> (SocketAddr, RelayRoute) {
        let relay_udp_addr = from.parse().unwrap();
        (virtual_addr_for_session(session_id), RelayRoute { session_id, local_role: RELAY_ROLE_HOST, relay_udp_addr, client_ip: None, direct: None })
    }

    #[test]
    fn made_up_sessions_do_not_replace_registered_ones() {
        let mut routes = Routes::default();
        for id in 2_000..2_010 {
            let (vaddr, relay) = route(id, "10.0.0.1:29601");
            routes.register(vaddr, relay);
        }
        // One that started without registration, and stays in use.
        let (active, relay) = route(3_000, "10.0.0.1:29601");
        for id in 100_000..150_000 {
            let (vaddr, forged) = route(id, "6.6.6.6:6");
            routes.receive(vaddr, forged);
            if id % 100 == 0 {
                routes.receive(active, relay.clone());
            }
            assert!(routes.discovered.len() <= MAX_DISCOVERED_ROUTES);
        }
        assert_eq!(routes.registered.len(), 10);
        assert!(routes.get(&active).is_some());
        // A forged packet for a registered session does not redirect it.
        let (vaddr, forged) = route(2_000, "6.6.6.6:6");
        assert!(!routes.receive(vaddr, forged));
        assert!(routes.receive(vaddr, relay.clone()));
        assert_eq!(routes.get(&vaddr).unwrap().relay_udp_addr, "10.0.0.1:29601".parse().unwrap());
    }

    #[test]
    fn registered_routes_are_bounded_and_replace_discovered_ones() {
        let mut routes = Routes::default();
        let (active, relay) = route(2_000, "10.0.0.1:29601");
        routes.receive(active, route(2_000, "6.6.6.6:6").1);
        routes.register(active, relay.clone());
        assert!(routes.discovered.is_empty());
        for id in 100_000..120_000 {
            let (vaddr, relay) = route(id, "10.0.0.1:29601");
            routes.register(vaddr, relay);
            routes.receive(active, relay_clone(&routes, active));
        }
        assert_eq!(routes.registered.len(), MAX_REGISTERED_ROUTES);
        assert_eq!(routes.get(&active).unwrap().relay_udp_addr, relay.relay_udp_addr);
    }

    fn relay_clone(routes: &Routes, vaddr: SocketAddr) -> RelayRoute {
        routes.get(&vaddr).unwrap()
    }

    #[tokio::test]
    async fn only_the_relay_says_where_a_client_is() {
        let socket = make_host_socket("127.0.0.1:0".parse().unwrap(), "", false).unwrap();
        let relay: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let client: IpAddr = "203.0.113.7".parse().unwrap();
        let known = socket.register_client_route(2_000, relay, Some(client));
        let old_relay = socket.register_client_route(3_000, relay, None);
        assert_eq!(socket.source_ip(known), client);
        assert_eq!(socket.source_ip(old_relay), relay.ip());
        // Somebody who imitates the relay counts as himself.
        let (vaddr, forged) = route(4_000, "6.6.6.6:6");
        let forged_ip = forged.relay_udp_addr.ip();
        socket.routes.write().unwrap().receive(vaddr, forged);
        assert_eq!(socket.source_ip(vaddr), forged_ip);
    }

    #[tokio::test]
    async fn a_flood_of_relay_packets_fills_no_memory() {
        let socket = make_host_socket("127.0.0.1:0".parse().unwrap(), "", false).unwrap();
        let addr = socket.local_addr_direct().unwrap();
        // Its driver receives the packets.
        let _endpoint = quinn::Endpoint::new_with_abstract_socket(
            quinn::EndpointConfig::default(),
            Some(crate::tls::make_server_config().unwrap()),
            socket.clone(),
            Arc::new(quinn::TokioRuntime),
        )
        .unwrap();
        let registered = socket.register_relay_route(2_000, "127.0.0.1:9".parse().unwrap());
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        for id in 100_000..110_000 {
            sender.send_to(&encode_relay_data(id, RELAY_ROLE_CLIENT, b"x"), addr).await.unwrap();
            if id % 50 == 0 {
                tokio::task::yield_now().await;
            }
        }
        let full = async {
            while socket.routes.read().unwrap().discovered.len() < MAX_DISCOVERED_ROUTES {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), full).await.unwrap();
        let routes = socket.routes.read().unwrap();
        assert_eq!((routes.registered.len(), routes.discovered.len()), (1, MAX_DISCOVERED_ROUTES));
        assert!(routes.get(&registered).is_some());
    }
}

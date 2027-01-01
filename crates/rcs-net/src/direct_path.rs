//! Background direct-path probing, NAT address learning, and relay fallback for relayed sessions.
//!
//! Quinn stays bound to the session's virtual relay address (`127.255.x.y:port`). This module
//! decides whether `RcsUdpSocket` sends session datagrams via the relay or directly to a proven
//! peer address, without triggering QUIC connection migration.

use crate::session::ConnectionRoute;
use rand::{rngs::OsRng, RngCore};
use rcs_protocol::{RELAY_ROLE_CLIENT, RELAY_ROLE_HOST};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// All new UDP packets start with `[0x01, b'R', b'C']`, matching `is_rcs_udp_control`.
/// Older peers silently consume them and never pass them to Quinn, keeping sessions on the relay.
pub const MAGIC_DIRECT_PROBE: [u8; 4] = [0x01, b'R', b'C', b'Q'];
pub const MAGIC_DIRECT_ACK: [u8; 4] = [0x01, b'R', b'C', b'K'];
pub const MAGIC_DIRECT_DATA: [u8; 4] = [0x01, b'R', b'C', b'U'];

pub const DIRECT_CTRL_LEN: usize = 22; // 4B magic + 8B session_id + 1B role + 1B flags + 8B nonce
pub const DIRECT_DATA_HEADER_LEN: usize = 13; // 4B magic + 8B session_id + 1B role

/// Sender has proven a direct path to the receiver (received a valid ack for its own nonce).
pub const FLAG_PEER_PROVEN: u8 = 0x01;
/// Sender is currently sending session datagrams over the direct path.
pub const FLAG_USING_DIRECT: u8 = 0x02;

const MAX_CANDIDATES: usize = 16;
const MAX_PENDING_NONCES: usize = 64;
const NONCE_TTL: Duration = Duration::from_secs(5);
const PROBE_STABLE_TIMEOUT: Duration = Duration::from_millis(600);
const LOCAL_PROOF_TTL: Duration = Duration::from_secs(3);

const DIRECT_SILENCE_TIMEOUT: Duration = Duration::from_secs(2);
const DIRECT_KEEPALIVE_INTERVAL: Duration = Duration::from_millis(450);
/// `rcs-relay` expires idle sessions after 120 s; keep the relay slot and NAT pinhole warm.
const RELAY_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const STABLE_DIRECT_RESET: Duration = Duration::from_secs(30);

const VERIFY_INTERVAL_FIRST: Duration = Duration::from_millis(150);
const VERIFY_INTERVAL_STABLE: Duration = Duration::from_millis(400);
const REVERSE_PROBE_MIN_INTERVAL: Duration = Duration::from_millis(150);
const STABLE_ACKS_REQUIRED: u32 = 3;

const PROBE_BACKOFF_MS: &[u64] = &[
    200, 200, 300, 500, 500, 1_000, 1_000, 2_000, 4_000, 8_000, 15_000, 30_000,
];

pub fn encode_direct_probe(session_id: u64, role: u8, flags: u8, nonce: u64) -> [u8; DIRECT_CTRL_LEN] {
    encode_ctrl(MAGIC_DIRECT_PROBE, session_id, role, flags, nonce)
}

pub fn decode_direct_probe(buf: &[u8]) -> Option<(u64, u8, u8, u64)> {
    decode_ctrl(MAGIC_DIRECT_PROBE, buf)
}

pub fn encode_direct_ack(session_id: u64, role: u8, flags: u8, nonce: u64) -> [u8; DIRECT_CTRL_LEN] {
    encode_ctrl(MAGIC_DIRECT_ACK, session_id, role, flags, nonce)
}

pub fn decode_direct_ack(buf: &[u8]) -> Option<(u64, u8, u8, u64)> {
    decode_ctrl(MAGIC_DIRECT_ACK, buf)
}

fn encode_ctrl(
    magic: [u8; 4],
    session_id: u64,
    role: u8,
    flags: u8,
    nonce: u64,
) -> [u8; DIRECT_CTRL_LEN] {
    let mut out = [0u8; DIRECT_CTRL_LEN];
    out[0..4].copy_from_slice(&magic);
    out[4..12].copy_from_slice(&session_id.to_be_bytes());
    out[12] = role;
    out[13] = flags;
    out[14..22].copy_from_slice(&nonce.to_be_bytes());
    out
}

fn decode_ctrl(magic: [u8; 4], buf: &[u8]) -> Option<(u64, u8, u8, u64)> {
    if buf.len() < DIRECT_CTRL_LEN || buf[0..4] != magic {
        return None;
    }
    let session_id = u64::from_be_bytes(buf[4..12].try_into().ok()?);
    let role = buf[12];
    let flags = buf[13];
    let nonce = u64::from_be_bytes(buf[14..22].try_into().ok()?);
    Some((session_id, role, flags, nonce))
}

pub fn encode_direct_data(session_id: u64, role: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DIRECT_DATA_HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC_DIRECT_DATA);
    out.extend_from_slice(&session_id.to_be_bytes());
    out.push(role);
    out.extend_from_slice(payload);
    out
}

pub fn encode_direct_data_into<'a>(
    session_id: u64,
    role: u8,
    payload: &[u8],
    buf: &'a mut [u8],
) -> Option<&'a [u8]> {
    let total = DIRECT_DATA_HEADER_LEN + payload.len();
    if buf.len() < total {
        return None;
    }
    buf[0..4].copy_from_slice(&MAGIC_DIRECT_DATA);
    buf[4..12].copy_from_slice(&session_id.to_be_bytes());
    buf[12] = role;
    buf[DIRECT_DATA_HEADER_LEN..total].copy_from_slice(payload);
    Some(&buf[..total])
}

pub fn decode_direct_data(buf: &[u8]) -> Option<(u64, u8, &[u8])> {
    if buf.len() > DIRECT_DATA_HEADER_LEN && buf[0..4] == MAGIC_DIRECT_DATA {
        let session_id = u64::from_be_bytes(buf[4..12].try_into().ok()?);
        Some((session_id, buf[12], &buf[DIRECT_DATA_HEADER_LEN..]))
    } else {
        None
    }
}

fn is_peer_role(local_role: u8, sender_role: u8) -> bool {
    matches!(sender_role, RELAY_ROLE_HOST | RELAY_ROLE_CLIENT) && sender_role != local_role
}

fn classify_learned_route(addr: SocketAddr) -> ConnectionRoute {
    match addr.ip() {
        IpAddr::V4(v4) if v4.is_private() || v4.is_loopback() => ConnectionRoute::Direct,
        _ => ConnectionRoute::P2pHolePunched,
    }
}

fn backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(PROBE_BACKOFF_MS.len() - 1);
    Duration::from_millis(PROBE_BACKOFF_MS[idx])
}

fn stability_window(fallback_count: u32) -> Duration {
    Duration::from_secs(u64::from(fallback_count).saturating_mul(2).min(10))
}

#[derive(Debug, Clone)]
pub struct TokenBucket {
    tokens: f64,
    capacity: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_per_sec: f64, now: Instant) -> Self {
        Self { tokens: capacity, capacity, refill_per_sec, last: now }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMode {
    Relay,
    Direct {
        addr: SocketAddr,
        route: ConnectionRoute,
        switched_at: Instant,
        last_ack: Instant,
        last_rx: Instant,
        last_keepalive_tx: Instant,
    },
}

#[derive(Debug)]
struct Candidate {
    addr: SocketAddr,
    route: ConnectionRoute,
    learned: bool,
    local_proven: bool,
    peer_proven: bool,
    stable_since: Option<Instant>,
    stable_acks: u32,
    last_ack_at: Option<Instant>,
    last_probe_tx: Option<Instant>,
}

#[derive(Debug)]
struct PendingNonce {
    addr: SocketAddr,
    sent_at: Instant,
    stability_timed_out: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProbeReply {
    Ignore,
    Respond {
        ack: [u8; DIRECT_CTRL_LEN],
        reverse_probe: Option<[u8; DIRECT_CTRL_LEN]>,
        wake: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum AckOutcome {
    Ignored,
    KeptAlive,
    VerifiedNeedMore,
    Promoted(SocketAddr, ConnectionRoute),
}

#[derive(Debug)]
pub struct TickActions {
    pub probes: Vec<(SocketAddr, [u8; DIRECT_CTRL_LEN])>,
    pub send_relay_reg: bool,
    pub fell_back: bool,
    pub next_wake: Instant,
}

pub struct DirectPathState {
    session_id: u64,
    local_role: u8,
    has_v6: bool,
    enabled: bool,
    mode: ActiveMode,
    candidates: Vec<Candidate>,
    pending_nonces: HashMap<u64, PendingNonce>,
    answer_limiter: TokenBucket,
    fallback_count: u32,
    last_fallback_at: Option<Instant>,
    probe_attempt: u32,
    next_probe_at: Instant,
    last_relay_keepalive_at: Instant,
}

impl DirectPathState {
    pub fn new(
        session_id: u64,
        local_role: u8,
        has_v6: bool,
        initial_candidates: &[(SocketAddr, ConnectionRoute)],
        now: Instant,
    ) -> Self {
        let mut state = Self {
            session_id,
            local_role,
            has_v6,
            enabled: false,
            mode: ActiveMode::Relay,
            candidates: Vec::new(),
            pending_nonces: HashMap::new(),
            answer_limiter: TokenBucket::new(8.0, 16.0, now),
            fallback_count: 0,
            last_fallback_at: None,
            probe_attempt: 0,
            next_probe_at: now,
            last_relay_keepalive_at: now,
        };
        for &(addr, route) in initial_candidates {
            state.add_candidate(addr, route, false);
        }
        state
    }

    pub fn enable(&mut self, now: Instant) {
        self.enabled = true;
        self.probe_attempt = 0;
        self.next_probe_at = now;
        self.last_relay_keepalive_at = now;
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.mode = ActiveMode::Relay;
        self.pending_nonces.clear();
    }

    #[cfg(test)]
    pub fn mode(&self) -> ActiveMode {
        self.mode
    }

    fn add_candidate(&mut self, addr: SocketAddr, route: ConnectionRoute, learned: bool) {
        if addr.is_ipv6() && !self.has_v6 {
            return;
        }
        if self.candidates.iter().any(|c| c.addr == addr) {
            return;
        }
        if self.candidates.len() >= MAX_CANDIDATES {
            let evict = self.candidates.iter().position(|c| c.learned && !c.local_proven);
            match evict {
                Some(idx) => {
                    self.candidates.remove(idx);
                }
                None => return,
            }
        }
        self.candidates.push(Candidate {
            addr,
            route,
            learned,
            local_proven: false,
            peer_proven: false,
            stable_since: None,
            stable_acks: 0,
            last_ack_at: None,
            last_probe_tx: None,
        });
    }

    fn issue_probe(&mut self, addr: SocketAddr, flags: u8, now: Instant) -> [u8; DIRECT_CTRL_LEN] {
        let mut nonce = OsRng.next_u64();
        while nonce == 0 || self.pending_nonces.contains_key(&nonce) {
            nonce = OsRng.next_u64();
        }
        if self.pending_nonces.len() >= MAX_PENDING_NONCES {
            if let Some(oldest) = self
                .pending_nonces
                .iter()
                .min_by_key(|(_, p)| p.sent_at)
                .map(|(k, _)| *k)
            {
                self.pending_nonces.remove(&oldest);
            }
        }
        self.pending_nonces.insert(
            nonce,
            PendingNonce { addr, sent_at: now, stability_timed_out: false },
        );
        encode_direct_probe(self.session_id, self.local_role, flags, nonce)
    }

    pub fn on_probe(
        &mut self,
        src: SocketAddr,
        sender_role: u8,
        _flags: u8,
        nonce: u64,
        now: Instant,
        allow_global: impl FnOnce() -> bool,
    ) -> ProbeReply {
        if !self.enabled || !is_peer_role(self.local_role, sender_role) {
            return ProbeReply::Ignore;
        }
        if src.is_ipv6() && !self.has_v6 {
            return ProbeReply::Ignore;
        }
        if !self.answer_limiter.allow(now) || !allow_global() {
            return ProbeReply::Ignore;
        }

        // Learn the peer's NAT-mapped source address from valid session probes.
        self.add_candidate(src, classify_learned_route(src), true);

        let src_proven = self
            .candidates
            .iter()
            .any(|c| c.addr == src && c.local_proven);
        let mut my_flags = 0u8;
        if src_proven {
            my_flags |= FLAG_PEER_PROVEN;
        }
        if matches!(self.mode, ActiveMode::Direct { addr, .. } if addr == src) {
            my_flags |= FLAG_USING_DIRECT;
        }
        let ack = encode_direct_ack(self.session_id, self.local_role, my_flags, nonce);

        // Immediately reverse-probe when still on relay so NAT pinholes converge in ~1.5 RTT.
        let mut reverse_probe = None;
        let mut wake = false;
        if matches!(self.mode, ActiveMode::Relay) {
            let need_reverse = self.candidates.iter().find(|c| c.addr == src).is_some_and(|c| {
                (!c.local_proven || !c.peer_proven)
                    && c.last_probe_tx.is_none_or(|t| {
                        now.saturating_duration_since(t) >= REVERSE_PROBE_MIN_INTERVAL
                    })
            });
            if need_reverse {
                let probe_flags = if src_proven { FLAG_PEER_PROVEN } else { 0 };
                reverse_probe = Some(self.issue_probe(src, probe_flags, now));
                if let Some(c) = self.candidates.iter_mut().find(|c| c.addr == src) {
                    c.last_probe_tx = Some(now);
                }
                wake = true;
            }
        }

        ProbeReply::Respond { ack, reverse_probe, wake }
    }

    pub fn on_ack(
        &mut self,
        src: SocketAddr,
        sender_role: u8,
        flags: u8,
        echoed_nonce: u64,
        now: Instant,
    ) -> AckOutcome {
        if !self.enabled || !is_peer_role(self.local_role, sender_role) {
            return AckOutcome::Ignored;
        }
        let Some(pending) = self.pending_nonces.get(&echoed_nonce) else {
            return AckOutcome::Ignored;
        };
        // Require exact source match without consuming the nonce on a spoofed mismatch.
        if pending.addr != src {
            return AckOutcome::Ignored;
        }
        let expired = now.saturating_duration_since(pending.sent_at) > NONCE_TTL;
        self.pending_nonces.remove(&echoed_nonce);
        if expired {
            return AckOutcome::Ignored;
        }

        if let ActiveMode::Direct { addr, switched_at, last_ack, last_rx, .. } = &mut self.mode {
            if *addr == src {
                *last_ack = now;
                *last_rx = now;
                if now.saturating_duration_since(*switched_at) >= STABLE_DIRECT_RESET {
                    self.fallback_count = 0;
                }
                return AckOutcome::KeptAlive;
            }
        }

        let peer_proven = (flags & FLAG_PEER_PROVEN) != 0;
        let Some(c) = self.candidates.iter_mut().find(|c| c.addr == src) else {
            return AckOutcome::Ignored;
        };
        c.local_proven = true;
        c.last_ack_at = Some(now);
        if peer_proven {
            c.peer_proven = true;
            c.stable_since.get_or_insert(now);
            c.stable_acks = c.stable_acks.saturating_add(1);
        } else {
            c.peer_proven = false;
            c.stable_since = None;
            c.stable_acks = 0;
        }
        self.probe_attempt = 0;

        if let Some((addr, route)) = self.try_promote(now) {
            return AckOutcome::Promoted(addr, route);
        }

        let verify_delay = if self.fallback_count == 0 {
            VERIFY_INTERVAL_FIRST
        } else {
            VERIFY_INTERVAL_STABLE
        };
        self.next_probe_at = self.next_probe_at.min(now + verify_delay);
        AckOutcome::VerifiedNeedMore
    }

    fn try_promote(&mut self, now: Instant) -> Option<(SocketAddr, ConnectionRoute)> {
        if !matches!(self.mode, ActiveMode::Relay) {
            return None;
        }
        let required_span = stability_window(self.fallback_count);
        if self.fallback_count > 0
            && self
                .last_fallback_at
                .is_some_and(|t| now.saturating_duration_since(t) < required_span)
        {
            return None;
        }

        let best = self
            .candidates
            .iter()
            .filter(|c| c.local_proven && c.peer_proven)
            .filter(|c| {
                self.fallback_count == 0
                    || (c.stable_acks >= STABLE_ACKS_REQUIRED
                        && c.stable_since.is_some_and(|t| {
                            now.saturating_duration_since(t) >= required_span
                        }))
            })
            // Prefer LAN/Direct over P2pHolePunched when both are proven.
            .min_by_key(|c| match c.route {
                ConnectionRoute::Direct => 0u8,
                ConnectionRoute::P2pHolePunched => 1u8,
                ConnectionRoute::PublicRelay => 2u8,
            })?;

        let (addr, route) = (best.addr, best.route);
        self.mode = ActiveMode::Direct {
            addr,
            route,
            switched_at: now,
            last_ack: now,
            last_rx: now,
            last_keepalive_tx: now,
        };
        Some((addr, route))
    }

    pub fn accept_direct_data(&mut self, src: SocketAddr, sender_role: u8, now: Instant) -> bool {
        if !self.enabled || !is_peer_role(self.local_role, sender_role) {
            return false;
        }
        if let ActiveMode::Direct { addr, last_rx, .. } = &mut self.mode {
            if *addr == src {
                *last_rx = now;
                return true;
            }
        }
        // Accept direct datagrams from a locally proven peer during the 1-RTT switchover window.
        self.candidates
            .iter()
            .any(|c| c.addr == src && c.local_proven)
    }

    fn fallback_to_relay(&mut self, failed_addr: SocketAddr, now: Instant) {
        self.mode = ActiveMode::Relay;
        self.fallback_count = self.fallback_count.saturating_add(1);
        self.last_fallback_at = Some(now);
        self.probe_attempt = 0;
        self.next_probe_at = now + VERIFY_INTERVAL_STABLE;
        self.last_relay_keepalive_at = now;
        if let Some(c) = self.candidates.iter_mut().find(|c| c.addr == failed_addr) {
            c.local_proven = false;
            c.peer_proven = false;
            c.stable_since = None;
            c.stable_acks = 0;
            c.last_ack_at = None;
        }
        self.pending_nonces.retain(|_, p| p.addr != failed_addr);
    }

    pub fn tick(&mut self, now: Instant) -> TickActions {
        let mut actions = TickActions {
            probes: Vec::new(),
            send_relay_reg: false,
            fell_back: false,
            next_wake: now + Duration::from_secs(60),
        };
        if !self.enabled {
            return actions;
        }

        // Any probe unacked past PROBE_STABLE_TIMEOUT breaks the anti-flap stability streak.
        let mut missed_addrs = Vec::new();
        for pending in self.pending_nonces.values_mut() {
            if !pending.stability_timed_out
                && now.saturating_duration_since(pending.sent_at) >= PROBE_STABLE_TIMEOUT
            {
                pending.stability_timed_out = true;
                missed_addrs.push(pending.addr);
            }
        }
        for addr in missed_addrs {
            if let Some(c) = self.candidates.iter_mut().find(|c| c.addr == addr) {
                c.stable_since = None;
                c.stable_acks = 0;
            }
        }
        self.pending_nonces
            .retain(|_, p| now.saturating_duration_since(p.sent_at) <= NONCE_TTL);

        match self.mode {
            ActiveMode::Direct {
                addr,
                switched_at,
                last_ack,
                last_keepalive_tx,
                ..
            } => {
                if now.saturating_duration_since(last_ack) >= DIRECT_SILENCE_TIMEOUT {
                    self.fallback_to_relay(addr, now);
                    actions.send_relay_reg = true;
                    actions.fell_back = true;
                    actions.next_wake = self.next_probe_at;
                    return actions;
                }
                if self.fallback_count > 0
                    && now.saturating_duration_since(switched_at) >= STABLE_DIRECT_RESET
                {
                    self.fallback_count = 0;
                }

                let mut next_keepalive = last_keepalive_tx + DIRECT_KEEPALIVE_INTERVAL;
                if now >= next_keepalive {
                    let pkt = self.issue_probe(addr, FLAG_PEER_PROVEN | FLAG_USING_DIRECT, now);
                    actions.probes.push((addr, pkt));
                    if let ActiveMode::Direct { last_keepalive_tx: tx, .. } = &mut self.mode {
                        *tx = now;
                    }
                    next_keepalive = now + DIRECT_KEEPALIVE_INTERVAL;
                }

                let mut next_relay_ka = self.last_relay_keepalive_at + RELAY_KEEPALIVE_INTERVAL;
                if now >= next_relay_ka {
                    self.last_relay_keepalive_at = now;
                    actions.send_relay_reg = true;
                    next_relay_ka = now + RELAY_KEEPALIVE_INTERVAL;
                }

                actions.next_wake = (last_ack + DIRECT_SILENCE_TIMEOUT)
                    .min(next_keepalive)
                    .min(next_relay_ka);
            }
            ActiveMode::Relay => {
                for c in &mut self.candidates {
                    if c.local_proven
                        && c.last_ack_at
                            .is_none_or(|t| now.saturating_duration_since(t) >= LOCAL_PROOF_TTL)
                    {
                        c.local_proven = false;
                        c.peer_proven = false;
                        c.stable_since = None;
                        c.stable_acks = 0;
                    }
                }

                if !self.candidates.is_empty() && now >= self.next_probe_at {
                    let to_probe: Vec<(SocketAddr, u8)> = self
                        .candidates
                        .iter()
                        .map(|c| (c.addr, if c.local_proven { FLAG_PEER_PROVEN } else { 0 }))
                        .collect();
                    let any_proven = self.candidates.iter().any(|c| c.local_proven);
                    for (addr, flags) in to_probe {
                        let pkt = self.issue_probe(addr, flags, now);
                        actions.probes.push((addr, pkt));
                        if let Some(c) = self.candidates.iter_mut().find(|c| c.addr == addr) {
                            c.last_probe_tx = Some(now);
                        }
                    }
                    if any_proven {
                        let delay = if self.fallback_count == 0 {
                            VERIFY_INTERVAL_FIRST
                        } else {
                            VERIFY_INTERVAL_STABLE
                        };
                        self.next_probe_at = now + delay;
                    } else {
                        let delay = backoff_delay(self.probe_attempt);
                        self.probe_attempt = self.probe_attempt.saturating_add(1);
                        self.next_probe_at = now + delay;
                    }
                }

                let mut wake = if self.candidates.is_empty() {
                    now + Duration::from_secs(60)
                } else {
                    self.next_probe_at
                };
                if let Some(earliest_timeout) = self
                    .pending_nonces
                    .values()
                    .filter(|p| !p.stability_timed_out)
                    .map(|p| p.sent_at + PROBE_STABLE_TIMEOUT)
                    .min()
                {
                    wake = wake.min(earliest_timeout);
                }
                actions.next_wake = wake;
            }
        }

        actions
    }
}

/// Thread-safe handle attached to a registered `RelayRoute` in `RcsUdpSocket`.
pub struct DirectPath {
    session_id: u64,
    /// Snapshot read lock-free-like (`RwLock::read`) on every `try_send` and `stats()` call.
    tx_target: RwLock<Option<(SocketAddr, ConnectionRoute)>>,
    state: Mutex<DirectPathState>,
    pub wake: Notify,
}

impl DirectPath {
    pub fn new(
        session_id: u64,
        local_role: u8,
        has_v6: bool,
        initial_candidates: &[(SocketAddr, ConnectionRoute)],
    ) -> Self {
        Self {
            session_id,
            tx_target: RwLock::new(None),
            state: Mutex::new(DirectPathState::new(
                session_id,
                local_role,
                has_v6,
                initial_candidates,
                Instant::now(),
            )),
            wake: Notify::new(),
        }
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn tx_target(&self) -> Option<(SocketAddr, ConnectionRoute)> {
        self.tx_target.read().ok().and_then(|g| *g)
    }

    pub fn active_route(&self) -> ConnectionRoute {
        self.tx_target()
            .map_or(ConnectionRoute::PublicRelay, |(_, route)| route)
    }

    pub fn enable(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.enable(Instant::now());
        }
        self.wake.notify_one();
    }

    pub fn disable(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.disable();
        }
        if let Ok(mut tx) = self.tx_target.write() {
            *tx = None;
        }
    }

    pub fn handle_probe(
        &self,
        src: SocketAddr,
        sender_role: u8,
        flags: u8,
        nonce: u64,
        allow_global: impl FnOnce() -> bool,
    ) -> ProbeReply {
        let Ok(mut s) = self.state.lock() else {
            return ProbeReply::Ignore;
        };
        s.on_probe(src, sender_role, flags, nonce, Instant::now(), allow_global)
    }

    pub fn handle_ack(
        &self,
        src: SocketAddr,
        sender_role: u8,
        flags: u8,
        echoed_nonce: u64,
    ) -> AckOutcome {
        let outcome = match self.state.lock() {
            Ok(mut s) => s.on_ack(src, sender_role, flags, echoed_nonce, Instant::now()),
            Err(_) => return AckOutcome::Ignored,
        };
        if let AckOutcome::Promoted(addr, route) = outcome {
            if let Ok(mut tx) = self.tx_target.write() {
                *tx = Some((addr, route));
            }
            tracing::info!(
                "Session {}: moved to direct path {addr} ({})",
                self.session_id,
                route.label()
            );
            self.wake.notify_one();
        } else if matches!(outcome, AckOutcome::VerifiedNeedMore) {
            self.wake.notify_one();
        }
        outcome
    }

    pub fn accept_direct_data(&self, src: SocketAddr, sender_role: u8) -> bool {
        self.state
            .lock()
            .is_ok_and(|mut s| s.accept_direct_data(src, sender_role, Instant::now()))
    }

    pub fn tick(&self) -> TickActions {
        let now = Instant::now();
        let actions = match self.state.lock() {
            Ok(mut s) => s.tick(now),
            Err(_) => TickActions {
                probes: Vec::new(),
                send_relay_reg: false,
                fell_back: false,
                next_wake: now + Duration::from_secs(60),
            },
        };
        if actions.fell_back {
            if let Ok(mut tx) = self.tx_target.write() {
                *tx = None;
            }
            tracing::warn!(
                "Session {}: direct path silent, falling back to public relay",
                self.session_id
            );
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn wire_roundtrips_and_control_prefix() {
        let probe = encode_direct_probe(42, RELAY_ROLE_CLIENT, FLAG_PEER_PROVEN, 0xDEAD_BEEF);
        assert!(rcs_protocol::is_rcs_udp_control(&probe));
        assert_eq!(
            decode_direct_probe(&probe),
            Some((42, RELAY_ROLE_CLIENT, FLAG_PEER_PROVEN, 0xDEAD_BEEF))
        );
        assert_eq!(decode_direct_ack(&probe), None);

        let ack = encode_direct_ack(42, RELAY_ROLE_HOST, FLAG_USING_DIRECT, 0xDEAD_BEEF);
        assert!(rcs_protocol::is_rcs_udp_control(&ack));
        assert_eq!(
            decode_direct_ack(&ack),
            Some((42, RELAY_ROLE_HOST, FLAG_USING_DIRECT, 0xDEAD_BEEF))
        );

        let data = encode_direct_data(77, RELAY_ROLE_HOST, b"quic");
        assert!(rcs_protocol::is_rcs_udp_control(&data));
        assert_eq!(decode_direct_data(&data), Some((77, RELAY_ROLE_HOST, &b"quic"[..])));
    }

    #[test]
    fn forged_replayed_wrong_source_and_wrong_role_answers_never_promote() {
        let now = Instant::now();
        let peer = addr("198.51.100.1:5000");
        let attacker = addr("198.51.100.99:6666");
        let mut s = DirectPathState::new(
            100,
            RELAY_ROLE_CLIENT,
            false,
            &[(peer, ConnectionRoute::P2pHolePunched)],
            now,
        );
        s.enable(now);
        let actions = s.tick(now);
        assert_eq!(actions.probes.len(), 1);
        let (_, _, _, nonce) = decode_direct_probe(&actions.probes[0].1).unwrap();

        // Forged nonce.
        assert_eq!(
            s.on_ack(peer, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce ^ 1, now),
            AckOutcome::Ignored
        );
        // Wrong role (self-reflection).
        assert_eq!(
            s.on_ack(peer, RELAY_ROLE_CLIENT, FLAG_PEER_PROVEN, nonce, now),
            AckOutcome::Ignored
        );
        // Wrong source IP:port (must also NOT consume the legitimate nonce).
        assert_eq!(
            s.on_ack(attacker, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce, now),
            AckOutcome::Ignored
        );
        // Valid ack without peer_proven sets local_proven only, does not promote yet.
        assert_eq!(
            s.on_ack(peer, RELAY_ROLE_HOST, 0, nonce, now),
            AckOutcome::VerifiedNeedMore
        );
        assert_eq!(s.mode(), ActiveMode::Relay);
        // Replaying the same nonce with FLAG_PEER_PROVEN fails because nonce was consumed.
        assert_eq!(
            s.on_ack(peer, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce, now),
            AckOutcome::Ignored
        );
        assert_eq!(s.mode(), ActiveMode::Relay);
        // Unproven attacker cannot inject direct data.
        assert!(!s.accept_direct_data(attacker, RELAY_ROLE_HOST, now));
    }

    #[test]
    fn nat_port_learning_and_bidirectional_proof() {
        let mut now = Instant::now();
        let host_pub = addr("203.0.113.10:4000");
        let client_nat = addr("198.51.100.20:54321");

        // Host initially knows NO address for the client (e.g. client STUN failed).
        let mut host = DirectPathState::new(7, RELAY_ROLE_HOST, false, &[], now);
        let mut client = DirectPathState::new(
            7,
            RELAY_ROLE_CLIENT,
            false,
            &[(host_pub, ConnectionRoute::P2pHolePunched)],
            now,
        );
        host.enable(now);
        client.enable(now);

        // Host has nothing to probe yet.
        assert!(host.tick(now).probes.is_empty());

        // Client probes host_pub; host learns client_nat, replies ACK, and reverse-probes!
        let c_probes = client.tick(now).probes;
        assert_eq!(c_probes.len(), 1);
        let (_, role, flags, nonce) = decode_direct_probe(&c_probes[0].1).unwrap();
        let ProbeReply::Respond { ack, reverse_probe, .. } =
            host.on_probe(client_nat, role, flags, nonce, now, || true)
        else {
            panic!("host should answer valid probe");
        };
        let rev = reverse_probe.expect("host should reverse-probe learned client_nat");

        // Client processes host's ACK (local_proven = true) and host's reverse probe.
        let (_, r, f, n) = decode_direct_ack(&ack).unwrap();
        assert_eq!(client.on_ack(host_pub, r, f, n, now), AckOutcome::VerifiedNeedMore);
        let (_, r, f, n) = decode_direct_probe(&rev).unwrap();
        let ProbeReply::Respond { ack: c_ack, .. } =
            client.on_probe(host_pub, r, f, n, now, || true)
        else {
            panic!("client should answer reverse probe");
        };

        // Host processes client's ACK (carries FLAG_PEER_PROVEN) -> host promotes immediately!
        let (_, r, f, n) = decode_direct_ack(&c_ack).unwrap();
        assert_eq!(f & FLAG_PEER_PROVEN, FLAG_PEER_PROVEN);
        assert_eq!(
            host.on_ack(client_nat, r, f, n, now),
            AckOutcome::Promoted(client_nat, ConnectionRoute::P2pHolePunched)
        );

        // Client's next probe gets FLAG_PEER_PROVEN from host -> client promotes!
        now += VERIFY_INTERVAL_FIRST;
        let c_probes2 = client.tick(now).probes;
        assert_eq!(c_probes2.len(), 1);
        let (_, r, f, n) = decode_direct_probe(&c_probes2[0].1).unwrap();
        let ProbeReply::Respond { ack: h_ack2, .. } =
            host.on_probe(client_nat, r, f, n, now, || true)
        else {
            panic!("host should answer");
        };
        let (_, r, f, n) = decode_direct_ack(&h_ack2).unwrap();
        assert_eq!(
            client.on_ack(host_pub, r, f, n, now),
            AckOutcome::Promoted(host_pub, ConnectionRoute::P2pHolePunched)
        );
    }

    #[test]
    fn silence_falls_back_and_anti_flap_requires_stability() {
        let mut now = Instant::now();
        let peer = addr("192.168.1.20:9000");
        let mut s = DirectPathState::new(
            99,
            RELAY_ROLE_CLIENT,
            false,
            &[(peer, ConnectionRoute::Direct)],
            now,
        );
        s.enable(now);

        // First upgrade succeeds on bidirectional ack.
        let p = s.tick(now).probes;
        let (_, _, _, n) = decode_direct_probe(&p[0].1).unwrap();
        assert_eq!(
            s.on_ack(peer, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, n, now),
            AckOutcome::Promoted(peer, ConnectionRoute::Direct)
        );

        // Direct path goes silent -> stays Direct at 1.9 s, falls back at 2.0 s.
        now += Duration::from_millis(1900);
        let act = s.tick(now);
        assert!(!act.fell_back);
        assert!(matches!(s.mode(), ActiveMode::Direct { .. }));

        now += Duration::from_millis(150);
        let act = s.tick(now);
        assert!(act.fell_back);
        assert!(act.send_relay_reg);
        assert_eq!(s.mode(), ActiveMode::Relay);

        // Flapping: 2 good probes, then 1 missed probe resets stability -> stays on Relay.
        for step in 0..2 {
            now += VERIFY_INTERVAL_STABLE;
            let p = s.tick(now).probes;
            assert_eq!(p.len(), 1, "step {step}");
            let (_, _, _, n) = decode_direct_probe(&p[0].1).unwrap();
            assert_eq!(
                s.on_ack(peer, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, n, now),
                AckOutcome::VerifiedNeedMore
            );
        }
        // Send one probe and drop its ack for > 600 ms.
        now += VERIFY_INTERVAL_STABLE;
        let _dropped = s.tick(now).probes;
        now += Duration::from_millis(700);
        let _ = s.tick(now);
        assert_eq!(s.mode(), ActiveMode::Relay);

        // Now link stays solid: must stay on Relay until >= 2 s of continuous acks after reset.
        let mut promoted = false;
        for _ in 0..10 {
            now += VERIFY_INTERVAL_STABLE;
            let p = s.tick(now).probes;
            if let Some((_, pkt)) = p.first() {
                let (_, _, _, n) = decode_direct_probe(pkt).unwrap();
                if matches!(
                    s.on_ack(peer, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, n, now),
                    AckOutcome::Promoted(_, _)
                ) {
                    promoted = true;
                    break;
                }
            }
        }
        assert!(promoted, "stable path should re-upgrade after stability window");
    }

    #[test]
    fn answers_are_rate_limited_and_ipv6_respects_has_v6() {
        let now = Instant::now();
        let peer = addr("192.168.1.5:5000");
        let v6_peer = addr("[2001:db8::1]:5000");
        let mut s = DirectPathState::new(
            55,
            RELAY_ROLE_HOST,
            false,
            &[(v6_peer, ConnectionRoute::P2pHolePunched)],
            now,
        );
        s.enable(now);
        // IPv6 candidate ignored when has_v6 == false.
        assert!(s.tick(now).probes.is_empty());
        assert_eq!(
            s.on_probe(v6_peer, RELAY_ROLE_CLIENT, 0, 1, now, || true),
            ProbeReply::Ignore
        );

        let mut answered = 0;
        for n in 1..=50 {
            if matches!(
                s.on_probe(peer, RELAY_ROLE_CLIENT, 0, n, now, || true),
                ProbeReply::Respond { .. }
            ) {
                answered += 1;
            }
        }
        assert_eq!(answered, 8, "per-session burst must be capped");
    }

    #[test]
    fn backoff_increases_and_caps() {
        assert_eq!(backoff_delay(0), Duration::from_millis(200));
        assert!(backoff_delay(5) > backoff_delay(0));
        assert_eq!(backoff_delay(100), Duration::from_secs(30));
    }
}

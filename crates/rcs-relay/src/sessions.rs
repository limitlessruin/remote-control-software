//! Relayed sessions: which two addresses exchange packets.
use rand::{rngs::OsRng, RngCore};
use rcs_protocol::{RELAY_ROLE_CLIENT, RELAY_ROLE_HOST};
use std::{
    collections::HashMap,
    net::SocketAddr,
    time::{Duration, Instant},
};

const MAX_SESSIONS: usize = 4096;
const MAX_IDLE: Duration = Duration::from_secs(120);
/// Both ends send something at least every 3 seconds. One that is silent for longer may have got a
/// new address, for example by changing from Wi-Fi to a mobile network. QUIC waits 15 seconds.
const MOVED_AFTER: Duration = Duration::from_secs(4);

struct End {
    addr: SocketAddr,
    heard: Instant,
}

struct Session {
    host: Option<End>,
    client: Option<End>,
    active: Instant,
}

#[derive(Default)]
pub(crate) struct Sessions(HashMap<u64, Session>);

impl Sessions {
    /// Returns `None` if there are too many. The number is a secret between the two ends, because
    /// whoever knows it may take part.
    pub fn create(&mut self, now: Instant) -> Option<u64> {
        if self.0.len() >= MAX_SESSIONS {
            self.remove_idle(now);
        }
        if self.0.len() >= MAX_SESSIONS {
            return None;
        }
        loop {
            let id = OsRng.next_u64();
            if id != 0 && !self.0.contains_key(&id) {
                self.0.insert(id, Session { host: None, client: None, active: now });
                return Some(id);
            }
        }
    }

    /// Notes where one end of a session is. Returns whether the packet belongs to it.
    pub fn heard(&mut self, id: u64, role: u8, from: SocketAddr, now: Instant) -> bool {
        let Some(session) = self.0.get_mut(&id).filter(|s| !is_idle(s, now)) else { return false };
        let end = match role {
            RELAY_ROLE_HOST => &mut session.host,
            RELAY_ROLE_CLIENT => &mut session.client,
            _ => return false,
        };
        if let Some(end) = end {
            if end.addr != from && now.saturating_duration_since(end.heard) < MOVED_AFTER {
                return false;
            }
        }
        *end = Some(End { addr: from, heard: now });
        session.active = now;
        true
    }

    /// Where a packet goes, if it belongs to a session with a known other end.
    pub fn forward(&mut self, id: u64, role: u8, from: SocketAddr, now: Instant) -> Option<SocketAddr> {
        if !self.heard(id, role, from, now) {
            return None;
        }
        let session = self.0.get(&id)?;
        let other = if role == RELAY_ROLE_HOST { &session.client } else { &session.host };
        other.as_ref().map(|end| end.addr)
    }

    pub fn remove_idle(&mut self, now: Instant) {
        self.0.retain(|_, session| !is_idle(session, now));
    }
}

fn is_idle(session: &Session, now: Instant) -> bool {
    now.saturating_duration_since(session.active) > MAX_IDLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn numbers_are_random() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let ids: Vec<u64> = (0..2000).map(|_| sessions.create(now).unwrap()).collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        assert!(!ids.contains(&0));
        // Neither counted up nor confined to a part of the range.
        assert!(ids.windows(2).all(|pair| pair[0].abs_diff(pair[1]) > 1 << 20));
        for bit in 0..64 {
            let set = ids.iter().filter(|id| **id >> bit & 1 == 1).count();
            assert!((800..1200).contains(&set), "bit {bit} is set in {set} of 2000");
        }
    }

    #[test]
    fn only_the_two_ends_take_part() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let id = sessions.create(now).unwrap();
        let (host, client, other) = (addr("10.0.0.1:1"), addr("10.0.0.2:2"), addr("10.0.0.3:3"));
        assert!(!sessions.heard(id ^ 1, RELAY_ROLE_HOST, other, now));
        assert_eq!(sessions.forward(id ^ 1, RELAY_ROLE_CLIENT, other, now), None);
        assert_eq!(sessions.0.len(), 1);
        assert!(!sessions.heard(id, 7, other, now));

        assert!(sessions.heard(id, RELAY_ROLE_HOST, host, now));
        assert_eq!(sessions.forward(id, RELAY_ROLE_CLIENT, client, now), Some(host));
        for role in [RELAY_ROLE_HOST, RELAY_ROLE_CLIENT] {
            assert!(!sessions.heard(id, role, other, now));
            assert_eq!(sessions.forward(id, role, other, now), None);
        }
        assert_eq!(sessions.forward(id, RELAY_ROLE_HOST, host, now), Some(client));
    }

    #[test]
    fn an_end_may_move_once_its_old_address_is_silent() {
        let mut sessions = Sessions::default();
        let start = Instant::now();
        let id = sessions.create(start).unwrap();
        let (host, wifi, mobile) = (addr("10.0.0.1:1"), addr("10.0.0.2:2"), addr("10.0.0.3:3"));
        sessions.heard(id, RELAY_ROLE_HOST, host, start);
        sessions.heard(id, RELAY_ROLE_CLIENT, wifi, start);
        let soon = start + Duration::from_secs(3);
        assert_eq!(sessions.forward(id, RELAY_ROLE_CLIENT, mobile, soon), None);
        let later = start + MOVED_AFTER;
        assert_eq!(sessions.forward(id, RELAY_ROLE_CLIENT, mobile, later), Some(host));
        assert_eq!(sessions.forward(id, RELAY_ROLE_HOST, host, later), Some(mobile));
    }

    #[test]
    fn sessions_are_limited_and_expire() {
        let mut sessions = Sessions::default();
        let start = Instant::now();
        let id = sessions.create(start).unwrap();
        while sessions.create(start).is_some() {}
        assert_eq!(sessions.0.len(), MAX_SESSIONS);
        let middle = start + MAX_IDLE;
        assert!(sessions.heard(id, RELAY_ROLE_HOST, addr("10.0.0.1:1"), middle));
        let end = middle + Duration::from_secs(1);
        assert!(sessions.create(end).is_some());
        assert_eq!(sessions.0.len(), 2);
        let late = middle + MAX_IDLE + Duration::from_secs(1);
        assert!(!sessions.heard(id, RELAY_ROLE_HOST, addr("10.0.0.1:1"), late));
    }
}

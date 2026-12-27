//! Active probing: when to send a short fast burst, how to pace it, and what it proved.

use super::Micros;
use crate::feedback::Outcome;
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeReason {
    /// At the start, after an interruption, when motion returns, or when the limit is raised.
    Regular,
    /// The application is idle, so normal traffic cannot show what the link can do.
    Search,
    /// The estimate fell sharply a moment ago; check whether that was temporary.
    Recovery,
}

#[derive(Debug, Clone, Copy)]
pub struct ProbeOrder {
    pub id: u32,
    pub reason: ProbeReason,
    pub bps: i64,
    /// The most the controller may take in one step.
    pub accept: i64,
    /// May discard a remembered link capacity.
    pub breaks: bool,
    created: Micros,
}

impl ProbeOrder {
    const PACKETS: u32 = 5;
    /// 15 ms worth of data.
    fn bytes(&self) -> i64 {
        self.bps * 15 / 8000
    }
}

const GAP: Micros = 5_000_000;
const LONG_AGO: Micros = i64::MIN / 4;

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Start,
    Waiting,
    Done,
}

/// Decides when to probe and how high.
pub struct ProbePlanner {
    phase: Phase,
    low: i64,
    high: i64,
    estimate: i64,
    born: Micros,
    last_any: Micros,
    last_search: Micros,
    last_request: Micros,
    drop_at: Micros,
    before_drop: i64,
    idle: bool,
    idle_since: Micros,
    idle_left: Micros,
    idle_rate: i64,
    orders: BTreeMap<u32, ProbeOrder>,
    next_id: u32,
}

impl ProbePlanner {
    pub fn new(low: i64, high: i64, now: Micros) -> Self {
        Self {
            phase: Phase::Start,
            low,
            high,
            estimate: 0,
            born: now,
            last_any: LONG_AGO,
            last_search: LONG_AGO,
            last_request: now,
            drop_at: LONG_AGO,
            before_drop: 0,
            idle: false,
            idle_since: now,
            idle_left: LONG_AGO,
            idle_rate: 0,
            orders: BTreeMap::new(),
            next_id: 1,
        }
    }

    pub fn find(&self, id: u32) -> Option<&ProbeOrder> {
        self.orders.get(&id)
    }

    /// Lowest rate worth returning to when the estimate has collapsed.
    fn rescue(&self) -> i64 {
        if self.low >= 10_000_000 || self.high <= self.low {
            return 0;
        }
        let mark = self.low + (self.high - self.low) / 5;
        if self.estimate >= mark {
            return 0;
        }
        self.high.min(mark.clamp(3_000_000, 10_000_000))
    }

    fn issue(&mut self, now: Micros, rates: &[i64], reason: ProbeReason, mut wait: bool) -> Vec<ProbeOrder> {
        let cap = self.high.min(80_000_000);
        let mut out = Vec::new();
        for &wanted in rates {
            wait &= wanted < cap;
            let bps = wanted.min(cap);
            if bps <= 0 || out.last().is_some_and(|o: &ProbeOrder| o.bps == bps) {
                continue;
            }
            let mut order = ProbeOrder { id: self.next_id, reason, bps, accept: bps, breaks: false, created: now };
            self.next_id += 1;
            if reason == ProbeReason::Search {
                // Without evidence for more, an idle sender may only return to where it was.
                let floor = self.rescue();
                let anchor = if self.idle_rate > 0 { self.idle_rate } else { self.estimate };
                order.accept = bps.min(anchor.max(floor));
                order.breaks = floor > 0;
            }
            self.orders.insert(order.id, order);
            if self.orders.len() > 128 {
                self.orders.pop_first();
            }
            out.push(order);
        }
        if !out.is_empty() {
            self.last_any = now;
            if reason != ProbeReason::Regular {
                self.last_search = now;
            }
            self.phase = if wait { Phase::Waiting } else { Phase::Done };
        }
        out
    }

    pub fn start(&mut self, start: i64, now: Micros) -> Vec<ProbeOrder> {
        self.estimate = start;
        self.issue(now, &[3 * start, 6 * start], ProbeReason::Regular, true)
    }

    pub fn set_high(&mut self, high: i64, now: Micros) -> Vec<ProbeOrder> {
        let old = std::mem::replace(&mut self.high, high);
        if self.phase == Phase::Done && high > old && self.estimate < high {
            return self.issue(now, &[high], ProbeReason::Regular, false);
        }
        Vec::new()
    }

    pub fn estimated(&mut self, bps: i64, now: Micros) {
        if (bps as f64) < 0.66 * self.estimate as f64 {
            self.drop_at = now;
            self.before_drop = self.estimate;
        }
        self.estimate = bps;
    }

    pub fn application_limited(&mut self, on: bool, now: Micros) -> Vec<ProbeOrder> {
        let was = std::mem::replace(&mut self.idle, on);
        if on && !was {
            self.idle_rate = self.estimate;
            self.idle_since = now;
        }
        if on || !was {
            return Vec::new();
        }
        self.idle_left = now;
        // A still desktop starts moving: its first frames can show at once what the link can do.
        if self.phase != Phase::Done
            || now - self.idle_since < GAP
            || now - self.last_any < 1_000_000
            || self.estimate as f64 >= 0.9 * self.high as f64
        {
            return Vec::new();
        }
        self.issue(now, &[2 * self.estimate, 4 * self.estimate], ProbeReason::Regular, true)
    }

    /// Called once overuse has cleared.
    pub fn recovered(&mut self, now: Micros) -> Vec<ProbeOrder> {
        let goal = 0.85 * self.before_drop as f64;
        if self.phase != Phase::Done
            || !(self.idle || now - self.idle_left < 3_000_000)
            || 0.95 * goal <= self.estimate as f64
            || now - self.drop_at >= GAP
            || now - self.last_request <= GAP
            || now - self.last_search < GAP
        {
            return Vec::new();
        }
        self.last_request = now;
        self.issue(now, &[goal as i64], ProbeReason::Recovery, false)
    }

    /// Reports are back after an interruption; `before` is the estimate from before it.
    pub fn resumed(&mut self, before: i64, now: Micros) -> Vec<ProbeOrder> {
        self.issue(now, &[before / 2, before * 17 / 20], ProbeReason::Regular, true)
    }

    /// Periodic work. `settling`: an earlier result is still being climbed towards.
    pub fn process(&mut self, now: Micros, settling: bool) -> Vec<ProbeOrder> {
        if self.phase == Phase::Waiting && now - self.last_any > 1_000_000 {
            self.phase = Phase::Done;
        }
        if self.phase != Phase::Done
            || !self.idle
            || settling
            || now < self.last_search.max(self.born) + GAP
            || self.estimate as f64 >= 0.9 * self.high as f64
        {
            return Vec::new();
        }
        let goal = (2 * self.estimate).max(self.idle_rate / 2).max(self.rescue());
        self.issue(now, &[goal], ProbeReason::Search, false)
    }
}

struct Active {
    order: ProbeOrder,
    bytes: i64,
    packets: u32,
    started: Micros,
}

/// Paces probe packets ahead of the normal budget.
#[derive(Default)]
pub struct ProbeSender {
    queue: VecDeque<Active>,
    next: Option<Micros>,
    running: bool,
}

impl ProbeSender {
    const LATE: Micros = 10_000;

    pub fn add(&mut self, order: ProbeOrder, now: Micros) {
        while self.queue.front().is_some_and(|a| now - a.order.created > 5_000_000) {
            self.drop_front();
        }
        self.queue.push_back(Active { order, bytes: 0, packets: 0, started: 0 });
    }

    fn drop_front(&mut self) {
        self.queue.pop_front();
        self.running = false;
        self.next = None;
    }

    /// The rate being probed right now.
    pub fn rate(&self) -> Option<i64> {
        self.queue.front().filter(|_| self.running).map(|a| a.order.bps)
    }

    /// A probe rides on real traffic, so it starts with a packet that is large enough.
    pub fn offer(&mut self, packet_bytes: i64) {
        if let (false, Some(a)) = (self.running, self.queue.front()) {
            if packet_bytes >= (a.order.bps / 4000).min(200) {
                self.running = true;
                self.next = None;
            }
        }
    }

    /// The cluster to charge a packet to, if one is due now.
    pub fn due(&mut self, now: Micros) -> Option<u32> {
        if !self.running {
            return None;
        }
        match self.next {
            Some(t) if now - t > Self::LATE => {
                self.drop_front(); // too late to be meaningful
                None
            }
            Some(t) if now < t => None,
            _ => self.queue.front().map(|a| a.order.id),
        }
    }

    pub fn sent(&mut self, now: Micros, bytes: i64) {
        let Some(a) = self.queue.front_mut().filter(|_| self.running) else {
            return;
        };
        if a.packets == 0 {
            a.started = now;
        }
        a.bytes += bytes;
        a.packets += 1;
        self.next = Some(a.started + a.bytes * 8_000_000 / a.order.bps);
        if a.bytes >= a.order.bytes() && a.packets >= ProbeOrder::PACKETS {
            self.queue.pop_front();
            self.next = None;
            self.running = !self.queue.is_empty();
        }
    }
}

struct Seen {
    packets: u32,
    bytes: i64,
    first: (Micros, i64), // arrival and size of the first packet to arrive
    last_arrival: Micros,
    first_sent: Micros,
    last: (Micros, i64), // send time and size of the last packet sent
    failed: bool,
}

/// Turns the arrivals of a cluster into a rate, or nothing if the cluster is unusable.
#[derive(Default)]
pub struct ProbeMeter {
    seen: BTreeMap<u32, Seen>,
}

impl ProbeMeter {
    fn add(&mut self, order: &ProbeOrder, sent: Micros, arrival: Micros, size: i64) -> Option<i64> {
        self.seen.retain(|id, s| *id == order.id || s.last_arrival + 1_000_000 >= arrival);
        let s = self.seen.entry(order.id).or_insert(Seen {
            packets: 0,
            bytes: 0,
            first: (arrival, size),
            last_arrival: arrival,
            first_sent: sent,
            last: (sent, size),
            failed: false,
        });
        if s.failed {
            return None;
        }
        s.first_sent = s.first_sent.min(sent);
        if sent >= s.last.0 {
            s.last = (sent, size);
        }
        if arrival < s.first.0 {
            s.first = (arrival, size);
        }
        s.last_arrival = s.last_arrival.max(arrival);
        s.bytes += size;
        s.packets += 1;
        if s.packets < ProbeOrder::PACKETS * 4 / 5 || s.bytes * 5 < order.bytes() * 4 {
            return None;
        }
        let (out, into) = (s.last.0 - s.first_sent, s.last_arrival - s.first.0);
        if out <= 0 || into <= 0 || out > 1_000_000 || into > 1_000_000 {
            s.failed = true;
            return None;
        }
        let tx = (s.bytes - s.last.1) as f64 * 8e6 / out as f64;
        let rx = (s.bytes - s.first.1) as f64 * 8e6 / into as f64;
        let floor = if order.reason == ProbeReason::Regular { 0.85 } else { 0.65 };
        if rx / tx < floor || rx / tx > 2.0 {
            s.failed = true;
            return None;
        }
        // Clearly slower arrival means the link was full: stay a little below it.
        let rate = if rx < 0.9 * tx { 0.95 * rx } else { rx.min(tx) };
        Some((rate as i64).min(order.bps))
    }

    /// One feedback yields at most one result, the fastest.
    pub fn feedback(&mut self, planner: &ProbePlanner, packets: &[Outcome]) -> Option<(ProbeOrder, i64)> {
        let mut found: BTreeMap<u32, (ProbeOrder, i64)> = BTreeMap::new();
        for p in packets {
            let (Some(order), Some(arrival)) = (p.cluster.and_then(|c| planner.find(c)), p.arrival) else {
                continue;
            };
            if let Some(rate) = self.add(order, p.sent, arrival, p.bytes) {
                found.insert(order.id, (*order, rate));
            } else if self.seen[&order.id].failed {
                found.remove(&order.id);
            }
        }
        found.into_values().max_by_key(|r| r.1)
    }
}

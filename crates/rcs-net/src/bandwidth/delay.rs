//! Delay signals: is the queue at the bottleneck growing, or already standing?

use super::Micros;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    Normal,
    /// The queue is draining: keep the rate.
    Under,
    Over,
}

#[derive(Clone, Copy)]
struct Group {
    first_send: Micros,
    last_send: Micros,
    first_arrival: Micros,
    last_arrival: Micros,
}

/// Packets sent within 5 ms form a group; consecutive groups are compared by their last packets.
#[derive(Default)]
pub struct ArrivalGroups {
    current: Option<Group>,
    previous: Option<Group>,
    reordered: u32,
}

impl ArrivalGroups {
    /// Returns (send delta, arrival delta) in milliseconds when a group completes.
    pub fn add(&mut self, send: Micros, arrival: Micros) -> Option<(f64, f64)> {
        let fresh = Group { first_send: send, last_send: send, first_arrival: arrival, last_arrival: arrival };
        let Some(g) = self.current.as_mut() else {
            self.current = Some(fresh);
            return None;
        };
        if send < g.first_send {
            return None;
        }
        let gap = arrival - g.last_arrival;
        let burst = gap <= 5_000 && gap < send - g.last_send && arrival - g.first_arrival < 100_000;
        if burst || send - g.first_send <= 5_000 {
            g.last_send = g.last_send.max(send);
            g.last_arrival = g.last_arrival.max(arrival);
            return None;
        }
        let done = *g;
        let mut out = None;
        if let Some(p) = self.previous {
            let ds = done.last_send - p.last_send;
            let da = done.last_arrival - p.last_arrival;
            if da - ds >= 3_000_000 {
                self.current = Some(fresh);
                self.previous = None;
                return None;
            }
            if da < 0 {
                self.reordered += 1;
                if self.reordered >= 3 {
                    *self = Self::default();
                }
                return None;
            }
            self.reordered = 0;
            if ds >= 0 {
                out = Some((ds as f64 / 1000.0, da as f64 / 1000.0));
            }
        }
        self.previous = Some(done);
        self.current = Some(fresh);
        out
    }
}

/// Slope of the smoothed queueing delay over the last 20 groups, against an adaptive threshold.
pub struct Trendline {
    history: VecDeque<(f64, f64)>,
    count: u32,
    consecutive: u32,
    last: Option<i64>,
    accumulated: f64,
    smooth: f64,
    previous: f64,
    duration: Option<f64>,
    threshold: f64,
    state: Usage,
}

impl Default for Trendline {
    fn default() -> Self {
        Self {
            history: VecDeque::new(),
            count: 0,
            consecutive: 0,
            last: None,
            accumulated: 0.0,
            smooth: 0.0,
            previous: 0.0,
            duration: None,
            threshold: 12.5,
            state: Usage::Normal,
        }
    }
}

impl Trendline {
    const WINDOW: usize = 20;

    pub fn state(&self) -> Usage {
        self.state
    }

    pub fn update(&mut self, send_delta: f64, arrival_delta: f64, now_ms: i64) -> Usage {
        let now_ms = self.last.map_or(now_ms, |l| now_ms.max(l));
        self.count = (self.count + 1).min(1000);
        self.accumulated += arrival_delta - send_delta;
        self.smooth = 0.9 * self.smooth + 0.1 * self.accumulated;
        self.history.push_back((now_ms as f64, self.smooth));
        if self.history.len() > Self::WINDOW {
            self.history.pop_front();
        }
        let mut slope = self.previous;
        if self.history.len() == Self::WINDOW {
            let n = Self::WINDOW as f64;
            let mx = self.history.iter().map(|p| p.0).sum::<f64>() / n;
            let my = self.history.iter().map(|p| p.1).sum::<f64>() / n;
            let num: f64 = self.history.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
            let den: f64 = self.history.iter().map(|p| (p.0 - mx).powi(2)).sum();
            if den > 0.0 {
                slope = num / den;
            }
        }
        if self.count < 2 {
            return self.state;
        }
        let score = f64::from(self.count.min(60)) * slope * 4.0;
        if score > self.threshold {
            let duration = self.duration.map_or(send_delta / 2.0, |d| d + send_delta);
            self.duration = Some(duration);
            self.consecutive += 1;
            if self.consecutive >= 2 && duration > 10.0 && slope >= self.previous {
                self.duration = Some(0.0);
                self.consecutive = 0;
                self.state = Usage::Over;
            }
        } else {
            self.duration = None;
            self.consecutive = 0;
            self.state = if score < -self.threshold { Usage::Under } else { Usage::Normal };
        }
        self.previous = slope;
        let size = score.abs();
        if let (true, Some(last)) = (size <= self.threshold + 15.0, self.last) {
            let gain = if size < self.threshold { 0.039 } else { 0.0087 };
            let ms = (now_ms - last).min(100) as f64;
            self.threshold = (self.threshold + (size - self.threshold) * gain * ms).clamp(6.0, 600.0);
        }
        self.last = Some(now_ms);
        self.state
    }
}

/// Catches a queue that is full and therefore no longer growing, which a slope cannot see.
///
/// The one-way delay is compared with its minimum over the last 15 to 30 seconds. The two
/// clocks need not agree, only run at about the same speed.
#[derive(Default)]
pub struct StandingQueue {
    minimum: Option<i64>,
    upcoming: Option<i64>,
    rotated: Micros,
    since: Option<Micros>,
    fired_at: Option<Micros>,
    last_excess: i64,
    futile: u32,
}

impl StandingQueue {
    const ENTER: i64 = 50_000;
    const LEAVE: i64 = 25_000;
    const SUSTAINED: Micros = 300_000;
    const BASE_WINDOW: Micros = 15_000_000;

    /// `delay` is the smallest one-way delay in a feedback batch, so short bursts do not count.
    pub fn update(&mut self, delay: i64, now: Micros) -> Option<Usage> {
        if now - self.rotated >= Self::BASE_WINDOW {
            self.minimum = self.upcoming.take();
            self.rotated = now;
        }
        self.upcoming = Some(self.upcoming.map_or(delay, |m| m.min(delay)));
        let base = self.minimum.map_or(delay, |m| m.min(delay));
        self.minimum = Some(base);

        let excess = delay - base;
        let limit = if self.fired_at.is_some() { Self::LEAVE } else { Self::ENTER };
        if excess < limit {
            self.settle();
            return None;
        }
        let since = *self.since.get_or_insert(now);
        if now - since < Self::SUSTAINED {
            return None;
        }
        // One step a second gives the queue time to drain before judging again.
        if self.fired_at.is_some_and(|t| now - t < 1_000_000) {
            return Some(Usage::Under);
        }
        let steady = (excess - self.last_excess).abs() <= excess / 20;
        self.futile = if self.fired_at.is_some() && steady { self.futile + 1 } else { 0 };
        self.last_excess = excess;
        if self.futile >= 3 {
            // Sending less did not help: the path itself became longer.
            self.minimum = Some(delay);
            self.upcoming = Some(delay);
            self.settle();
            return None;
        }
        self.fired_at = Some(now);
        // Sending slowly has not changed anything yet, so a lower target would not either.
        Some(if self.futile > 0 { Usage::Under } else { Usage::Over })
    }

    pub fn active(&self) -> bool {
        self.fired_at.is_some()
    }

    fn settle(&mut self) {
        self.since = None;
        self.fired_at = None;
        self.futile = 0;
    }
}

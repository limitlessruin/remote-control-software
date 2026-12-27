//! Turns delay, loss and probe results into one target rate (bits per second).

use super::{Loss, Micros, ProbeReason, Usage};

/// Delivered rate as a scalar Bayesian filter: a 500 ms first window, then 150 ms.
pub struct Throughput {
    start: Option<Micros>,
    bytes: i64,
    mean: f64, // kbit/s
    variance: f64,
    ready: bool,
}

impl Default for Throughput {
    fn default() -> Self {
        Self { start: None, bytes: 0, mean: 0.0, variance: 50.0, ready: false }
    }
}

impl Throughput {
    pub fn bps(&self) -> Option<f64> {
        self.ready.then_some(self.mean * 1000.0)
    }

    pub fn add(&mut self, arrival: Micros, size: i64) {
        let start = *self.start.get_or_insert(arrival);
        if arrival < start {
            return;
        }
        let window = if self.ready { 150_000 } else { 500_000 };
        let steps = (arrival - start) / window;
        if steps > 0 {
            let sample = self.bytes as f64 * 8000.0 / window as f64;
            self.start = Some(start + steps * window);
            self.bytes = 0;
            if !self.ready {
                self.mean = sample;
                self.ready = true;
            } else if steps == 1 {
                let spread = if self.mean > 0.0 { 10.0 * (self.mean - sample).abs() / self.mean } else { 10.0 };
                let noise = spread * spread;
                let prior = self.variance + 5.0;
                self.mean = (noise * self.mean + prior * sample) / (noise + prior);
                self.variance = noise * prior / (noise + prior);
            }
        }
        self.bytes += size;
    }
}

/// Remembered bottleneck: a centre with a band whose half width depends on the rate.
#[derive(Debug, Clone, Copy)]
pub struct Capacity {
    pub centre: f64,
    hits: usize,
}

impl Capacity {
    fn half(bps: f64) -> f64 {
        let cap = 2.5e6 + ((bps - 5e7) / 5e7).clamp(0.0, 1.0) * 2.5e6;
        cap.min(0.15 * bps)
    }
    fn lower(&self) -> f64 {
        self.centre - Self::half(self.centre)
    }
    fn upper(&self) -> f64 {
        self.centre + Self::half(self.centre)
    }
}

pub struct RateController {
    low: f64,
    high: f64,
    target: f64,
    link: Option<Capacity>,
    /// A probe saw this rate and when: climb there quickly.
    recover: Option<(f64, Micros)>,
    last_cut: Option<Micros>,
    last_target_cut: Option<Micros>,
    last_raise: Option<Micros>,
    idle: bool,
    idle_end: Option<Micros>,
    /// Delivered rate with instant attack and an 800 ms decay.
    peak: Option<(f64, Micros)>,
    seen: f64,
    outgrown: (Option<Micros>, u32),
}

impl RateController {
    pub fn new(low: i64, start: i64, high: i64) -> Self {
        let low = low.max(1) as f64;
        let high = (high as f64).max(low);
        let start = (start as f64).clamp(low, high);
        Self {
            low,
            high,
            target: start,
            link: None,
            recover: None,
            last_cut: None,
            last_target_cut: None,
            last_raise: None,
            idle: false,
            idle_end: None,
            peak: None,
            seen: start,
            outgrown: (None, 0),
        }
    }

    pub fn bps(&self) -> i64 {
        self.target.round() as i64
    }

    pub fn set_high(&mut self, high: i64) {
        self.high = (high as f64).max(self.low);
        self.set(self.target);
    }

    fn set(&mut self, v: f64) {
        self.target = v.clamp(self.low, self.high);
    }

    pub fn application_limited(&mut self, on: bool, now: Micros) {
        if on == self.idle {
            return;
        }
        self.idle = on;
        self.last_raise = Some(now);
        self.idle_end = (!on).then_some(now);
        if !on {
            self.peak = None;
        }
    }

    fn limited_lately(&self, now: Micros) -> bool {
        self.idle || self.idle_end.is_some_and(|t| now - t < 2_000_000)
    }

    /// The last probe result is still being climbed towards.
    pub fn settling(&self, now: Micros) -> bool {
        self.recover.is_some_and(|(_, at)| now - at < 10_000_000)
    }

    /// Nothing has been heard from the receiver for a while.
    pub fn stalled(&mut self) {
        self.recover = None;
        self.last_raise = None;
        self.set(self.target * 0.5);
    }

    fn remember(&mut self, base: f64) {
        if base < 5e6 {
            return;
        }
        match self.link.as_mut() {
            Some(l) if base >= l.lower() && base <= l.upper() => {
                l.centre = 0.95 * l.centre + 0.05 * base;
                l.hits = (l.hits + 1).min(2);
            }
            _ => self.link = Some(Capacity { centre: base, hits: 0 }),
        }
    }

    /// The remembered capacity is dropped when delivery beats it in 3 of ten 100 ms buckets.
    fn outgrow(&mut self, ack: f64, now: Micros) {
        let Some(upper) = self.link.map(|l| l.upper()).filter(|u| !self.idle && self.target >= *u) else {
            self.outgrown.0 = None;
            return;
        };
        let start = match self.outgrown.0 {
            Some(s) if now - s < 1_000_000 => s,
            _ => {
                self.outgrown = (Some(now), 0);
                now
            }
        };
        if ack > upper {
            self.outgrown.1 |= 1 << ((now - start) / 100_000);
        }
        if self.outgrown.1.count_ones() >= 3 {
            self.link = None;
            self.outgrown.0 = None;
        }
    }

    fn cut(&mut self, delay: bool, loss: bool, stray: bool, now: Micros, rtt: Micros) {
        if self.last_cut.is_some_and(|t| now - t < rtt.clamp(10_000, 200_000)) {
            return;
        }
        // Delivery says little about the link when the application sends too little,
        // or when the loss is not explained by load. Then step down from the target.
        let untrusted = self.limited_lately(now) || (loss && stray);
        let base = self.peak.map_or(self.target, |p| p.0);
        let mut next = self.target;
        let mut from_target = untrusted;
        if untrusted {
            next = 0.85 * self.target;
        } else {
            if delay {
                next = next.min(0.85 * base);
            }
            if loss && 0.9 * base < self.target {
                next = next.min(0.9 * base);
            } else if loss {
                next = next.min(0.85 * self.target);
                from_target = true;
            }
        }
        if from_target && self.last_target_cut.is_some_and(|t| now - t < 1_000_000) {
            return;
        }
        if !untrusted {
            self.remember(base);
        }
        let before = self.target;
        self.set(next);
        if self.target < before {
            self.last_cut = Some(now);
            if from_target {
                self.last_target_cut = Some(now);
            }
        }
    }

    fn raise(&mut self, ack: Option<f64>, now: Micros) {
        let seconds = self.last_raise.map_or(0.0, |t| ((now - t) as f64 / 1e6).min(1.0));
        self.last_raise = Some(now);
        if seconds <= 0.0 {
            return;
        }
        // An idle sender proves nothing, so growth stays tied to what was delivered.
        if let Some(a) = ack {
            self.seen = a;
        }
        let ceiling = 1.5 * self.seen + 10_000.0;
        if self.target >= ceiling {
            return;
        }
        let next = match (self.link, self.recover) {
            (Some(l), _) => {
                let climb = if self.target < l.centre { [20.0, 30.0, 40.0][l.hits] } else { 5.0 };
                self.target + Capacity::half(l.centre) / climb * seconds
            }
            (None, Some((goal, _))) if !self.idle && self.target < goal => {
                goal.min(self.target * 1.15f64.powf(seconds))
            }
            _ => self.target + (self.target * (1.08f64.powf(seconds) - 1.0)).max(1000.0),
        };
        self.set(next.min(ceiling));
        if self.recover.is_some_and(|(goal, _)| self.target >= goal) {
            self.recover = None;
        }
    }

    /// Applies a probe result. It can raise the target but never lowers it.
    #[allow(clippy::too_many_arguments)]
    pub fn probe(
        &mut self,
        reason: ProbeReason,
        result: i64,
        accept: i64,
        breaks: bool,
        delay: Usage,
        loss: Loss,
        now: Micros,
    ) -> bool {
        if delay != Usage::Normal || loss != Loss::Clear {
            return false;
        }
        let (rate, accept, before) = (result as f64, accept as f64, self.target);
        if reason == ProbeReason::Regular {
            if rate > self.target {
                self.set(rate);
            }
            return self.target > before;
        }
        let mut step = self.link.map_or(accept, |l| l.centre);
        if let (Some(l), Some((goal, _)), ProbeReason::Search, true) = (self.link, self.recover, reason, breaks) {
            if goal > l.upper() && rate.min(accept) > l.upper() {
                // Two probes in a row beat the remembered capacity.
                step = accept;
                self.link = Some(Capacity { centre: rate.min(accept), hits: 0 });
                self.outgrown.0 = None;
                self.recover = None;
            }
        }
        if rate.min(step) > self.target {
            self.set(rate.min(step));
        }
        if rate > step && rate > before {
            self.recover = Some((rate.min(self.high), now));
        }
        self.target > before || self.recover.is_some()
    }

    /// `full` tells that a queue is standing in front of the bottleneck. What is delivered then
    /// is what the link can carry, so an earlier peak no longer counts.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        delay: Usage,
        loss: Loss,
        stray: bool,
        full: bool,
        ack: Option<f64>,
        now: Micros,
        rtt: Micros,
    ) {
        if let Some(a) = ack {
            if full {
                self.peak = Some((a, now));
            } else if !self.limited_lately(now) {
                let value = match self.peak {
                    Some((p, at)) if a < p => p + (a - p) * (1.0 - (-((now - at) as f64) / 800_000.0).exp()),
                    _ => a,
                };
                self.peak = Some((value, now));
            }
            self.outgrow(a, now);
        }
        // Loss next to a standing queue needs no other explanation.
        let stray = stray && !full;
        let (over_delay, over_loss) = (delay == Usage::Over, loss == Loss::Over);
        if over_delay || over_loss {
            self.last_raise = None;
            self.recover = None;
            self.cut(over_delay, over_loss, stray, now, rtt);
            return;
        }
        // After an idle period, wait for a fresh delivery sample before growing.
        let stale = self.idle_end.is_some() && self.peak.is_none();
        if delay == Usage::Normal && loss == Loss::Clear && !stale {
            self.raise(ack, now);
        } else {
            self.last_raise = Some(now);
        }
    }
}

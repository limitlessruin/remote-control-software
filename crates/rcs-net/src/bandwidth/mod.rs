//! Send-side bandwidth estimation with active probing.
//!
//! [`BandwidthControl`] owns everything the sender needs. It never touches a socket or a clock,
//! so the same code runs in the media link and in the simulations below. Rates are in bits per
//! second and include packet overhead.

mod delay;
mod loss;
mod probe;
mod rate;

pub use delay::Usage;
pub use loss::Loss;
pub use probe::ProbeReason;

use crate::feedback::{Feedback, SendLedger};
pub use crate::feedback::Micros;
use delay::{ArrivalGroups, StandingQueue, Trendline};
use loss::{LossGate, PressureDetector};
use probe::{ProbeMeter, ProbeOrder, ProbePlanner, ProbeSender};
use rate::{RateController, Throughput};

/// Detects that the application sends clearly less than it is allowed to.
#[derive(Default)]
struct IdleDetector {
    credit: f64, // unused bits, up to half a second's worth
    at: Micros,
    idle: bool,
}

impl IdleDetector {
    fn sent(&mut self, bytes: i64) {
        self.credit -= bytes as f64 * 8.0;
    }

    fn update(&mut self, target: i64, now: Micros) -> bool {
        let rate = 0.65 * target as f64;
        let full = rate * 0.5;
        self.credit = (self.credit + rate * (now - self.at) as f64 / 1e6).clamp(-full, full);
        self.at = now;
        if self.credit > 0.8 * full {
            self.idle = true;
        } else if self.credit < 0.5 * full {
            self.idle = false;
        }
        self.idle
    }
}

pub struct BandwidthControl {
    ledger: SendLedger,
    groups: ArrivalGroups,
    trend: Trendline,
    standing: StandingQueue,
    delivered: Throughput,
    pressure: PressureDetector,
    loss: LossGate,
    rate: RateController,
    planner: ProbePlanner,
    sender: ProbeSender,
    meter: ProbeMeter,
    idle: IdleDetector,
    usage: Usage,
    origin: Option<Micros>,
    unanswered: Option<Micros>,
    /// The estimate before reports stopped, while they are missing.
    interrupted: Option<i64>,
    high: i64,
}

impl BandwidthControl {
    pub fn new(low: i64, start: i64, high: i64, now: Micros) -> Self {
        let rate = RateController::new(low, start, high);
        let mut this = Self {
            ledger: SendLedger::default(),
            groups: ArrivalGroups::default(),
            trend: Trendline::default(),
            standing: StandingQueue::default(),
            delivered: Throughput::default(),
            pressure: PressureDetector::default(),
            loss: LossGate::default(),
            planner: ProbePlanner::new(low, high, now),
            sender: ProbeSender::default(),
            meter: ProbeMeter::default(),
            idle: IdleDetector { at: now, ..Default::default() },
            usage: Usage::Normal,
            origin: None,
            unanswered: None,
            interrupted: None,
            high,
            rate,
        };
        let first = this.planner.start(this.rate.bps(), now);
        this.schedule(first, now);
        this
    }

    fn schedule(&mut self, orders: Vec<ProbeOrder>, now: Micros) {
        for o in orders {
            self.sender.add(o, now);
        }
    }

    pub fn target(&self) -> i64 {
        self.rate.bps()
    }

    /// The rate at which new media should be produced.
    pub fn media_rate(&self) -> i64 {
        self.target().min(self.pacing())
    }

    /// How fast waiting packets may leave.
    pub fn pacing(&self) -> i64 {
        let factor = if self.standing.active() {
            0.75 // well below the link, so the queue is gone within a second or so
        } else if self.target() as f64 > 0.95 * self.high as f64 {
            2.5 // the link has room to spare, so keep frames short
        } else {
            1.25 // faster would only fill the bottleneck and look like congestion
        };
        (self.target() as f64 * factor) as i64
    }

    /// False while packets go out but no reports come back.
    pub fn heard(&self) -> bool {
        self.interrupted.is_none()
    }

    /// The rate of the probe being sent. Until it is complete, media only leaves as part of it.
    pub fn probing(&self) -> Option<i64> {
        self.sender.rate()
    }

    pub fn set_high(&mut self, high: i64, now: Micros) {
        if high != self.high {
            self.high = high;
            self.rate.set_high(high);
            let orders = self.planner.set_high(high, now);
            self.schedule(orders, now);
        }
    }

    /// Announces a waiting media packet, which lets a scheduled probe begin.
    pub fn offer(&mut self, bytes: i64) {
        self.sender.offer(bytes);
    }

    /// The probe a packet should be sent for right now, if any.
    pub fn probe_due(&mut self, now: Micros) -> Option<u32> {
        self.sender.due(now)
    }

    /// Records a packet and returns its sequence number.
    pub fn sent(&mut self, now: Micros, bytes: i64, media: bool, cluster: Option<u32>) -> u16 {
        if cluster.is_some() {
            self.sender.sent(now, bytes);
        }
        if media {
            self.idle.sent(bytes);
        }
        self.unanswered.get_or_insert(now);
        self.ledger.add(now, bytes, cluster)
    }

    pub fn feedback(&mut self, feedback: &Feedback, now: Micros, rtt: Micros) {
        self.unanswered = None;
        let mut packets = self.ledger.apply(feedback);
        if packets.is_empty() {
            return;
        }
        if let Some(before) = self.interrupted.take() {
            let orders = self.planner.resumed(before, now);
            self.schedule(orders, now);
        }
        for p in &packets {
            self.pressure.add(p.sent, p.arrival.is_none());
        }
        let total = packets.len() as i64;
        packets.retain(|p| p.arrival.is_some());
        packets.sort_by_key(|p| p.arrival);
        for p in &packets {
            let arrival = p.arrival.unwrap_or_default();
            let origin = *self.origin.get_or_insert(arrival);
            self.delivered.add(arrival, p.bytes);
            if let Some((send, arrive)) = self.groups.add(p.sent, arrival) {
                if arrival >= origin {
                    self.trend.update(send, arrive, (arrival - origin) / 1000);
                }
            }
        }
        self.loss.add(total, total - packets.len() as i64, now, self.pressure.state());

        let was = self.usage;
        self.usage = self.trend.state();
        let shortest = packets.iter().filter_map(|p| p.arrival.map(|a| a - p.sent)).min();
        if let Some(verdict) = shortest.and_then(|d| self.standing.update(d, now)) {
            if self.usage != Usage::Over {
                self.usage = verdict;
            }
        }

        self.rate.update(
            self.usage,
            self.loss.state(),
            self.loss.unexplained(),
            self.standing.active(),
            self.delivered.bps(),
            now,
            rtt,
        );
        if let Some((order, bps)) = self.meter.feedback(&self.planner, &packets) {
            let verdict = self.loss.for_probes();
            let used =
                self.rate.probe(order.reason, bps, order.accept, order.breaks, self.usage, verdict, now);
            tracing::debug!(
                "probe {:?} at {} kbps measured {} kbps, used={used}, target {} kbps",
                order.reason,
                order.bps / 1000,
                bps / 1000,
                self.target() / 1000
            );
        }
        self.planner.estimated(self.target(), now);
        if was == Usage::Over && self.usage != Usage::Over {
            let orders = self.planner.recovered(now);
            self.schedule(orders, now);
        }
    }

    /// Periodic work, about every 25 ms.
    pub fn tick(&mut self, now: Micros, rtt: Micros) {
        let idle = self.idle.update(self.target(), now);
        self.rate.application_limited(idle, now);
        let orders = self.planner.application_limited(idle, now);
        self.schedule(orders, now);
        // Reports stopped although packets are out: assume the worst and back off.
        if self.unanswered.is_some_and(|t| now - t > 1_000_000 + rtt) {
            self.unanswered = Some(now - rtt);
            self.interrupted.get_or_insert(self.rate.bps());
            self.rate.stalled();
            self.planner.estimated(self.target(), now);
        }
        let orders = self.planner.process(now, self.rate.settling(now));
        self.schedule(orders, now);
    }
}

#[cfg(test)]
mod tests;

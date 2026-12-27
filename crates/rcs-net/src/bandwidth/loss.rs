//! Loss signals: does loss mean a full link, or just a bad radio?

use super::Micros;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    Hold,
    Clear,
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    Idle,
    Entering,
    Detected,
}

/// Correlates the send rate with the loss rate over 100 ms groups. Loss that rises together
/// with our own rate points at a saturated link; otherwise the rate should be kept.
pub struct PressureDetector {
    groups: VecDeque<(i64, i64)>, // sent, lost
    bucket: Option<i64>,
    open: (i64, i64),
    entering: u32,
    clearing: u32,
    enter_at: Micros,
    clear_at: Micros,
    evidence_at: Micros,
    phase: Pressure,
    correlation: Option<f64>,
    mean_loss: f64,
}

impl Default for PressureDetector {
    fn default() -> Self {
        Self {
            groups: VecDeque::new(),
            bucket: None,
            open: (0, 0),
            entering: 0,
            clearing: 0,
            enter_at: 0,
            clear_at: 0,
            evidence_at: 0,
            phase: Pressure::Idle,
            correlation: None,
            mean_loss: 0.0,
        }
    }
}

impl PressureDetector {
    pub fn state(&self) -> Pressure {
        self.phase
    }

    fn measure(&mut self) {
        self.correlation = None;
        self.mean_loss = 0.0;
        let usable: Vec<(f64, f64)> = self
            .groups
            .iter()
            .filter(|g| g.0 >= 10)
            .map(|g| (g.0 as f64, g.1 as f64 / g.0 as f64))
            .collect();
        if usable.is_empty() {
            return;
        }
        let n = usable.len() as f64;
        let total: f64 = usable.iter().map(|g| g.0).sum();
        let mean_sent = total / n;
        self.mean_loss = usable.iter().map(|g| g.1).sum::<f64>() / n;
        if usable.len() < 14 || total < 200.0 {
            return;
        }
        let (mut ss, mut ll, mut sl) = (0.0, 0.0, 0.0);
        for (sent, loss) in usable {
            let (a, b) = (sent - mean_sent, loss - self.mean_loss);
            ss += a * a;
            ll += b * b;
            sl += a * b;
        }
        // The send rate must vary by more than counting noise for the result to mean anything.
        let p = self.mean_loss.clamp(0.01, 0.5);
        let noise = (2.0 * (mean_sent * p * (1.0 - p)).sqrt()).max(2.5);
        if (ss / n).sqrt() < noise || ll / n < 2.5e-5 || ss <= 0.0 {
            return;
        }
        self.correlation = Some(sl / (ss * ll).sqrt());
    }

    fn observe(&mut self, now: Micros) {
        self.measure();
        let low = self.groups.len() >= 20 && self.mean_loss < 0.015;
        let over = !low && self.correlation.is_some_and(|r| r > 0.6);
        match self.phase {
            Pressure::Idle => {
                if over {
                    self.phase = Pressure::Entering;
                    self.enter_at = now;
                    self.entering = 1;
                }
            }
            Pressure::Entering => {
                if low {
                    self.phase = Pressure::Idle;
                } else if over {
                    self.entering += 1;
                    if self.entering >= 6 || now - self.enter_at >= 1_000_000 {
                        self.phase = Pressure::Detected;
                        self.evidence_at = now;
                        self.clearing = 0;
                    }
                } else {
                    self.entering = 0;
                    if now - self.enter_at >= 1_000_000 {
                        self.phase = Pressure::Idle;
                    }
                }
            }
            Pressure::Detected => {
                if low {
                    if self.clearing == 0 {
                        self.clear_at = now;
                    }
                    self.clearing += 1;
                    if self.clearing >= 8 || now - self.clear_at >= 800_000 {
                        self.phase = Pressure::Idle;
                        return;
                    }
                } else {
                    self.clearing = 0;
                    if self.correlation.is_some_and(|r| r > 0.5) {
                        self.evidence_at = now;
                    }
                }
                if now - self.evidence_at >= 3_000_000 {
                    self.phase = Pressure::Idle;
                }
            }
        }
    }

    pub fn add(&mut self, sent_at: Micros, lost: bool) {
        let slot = sent_at / 100_000;
        let current = *self.bucket.get_or_insert(slot);
        if slot < current {
            return;
        }
        if slot > current {
            self.groups.push_back(self.open);
            if self.groups.len() > 30 {
                self.groups.pop_front();
            }
            self.observe(slot * 100_000);
            self.open = (0, 0);
            self.bucket = Some(slot);
        }
        self.open.0 += 1;
        self.open.1 += i64::from(lost);
    }
}

/// Judges 500 ms loss windows against a moving reference level.
pub struct LossGate {
    window: Option<i64>,
    sent: i64,
    lost: i64,
    since: Micros,
    centre: Option<f64>,
    armed: Loss,
    armed_at: Micros,
    quiet: u32,
    quiet_at: Micros,
    result: Loss,
    stray: bool,
    judged: bool,
}

impl Default for LossGate {
    fn default() -> Self {
        Self {
            window: None,
            sent: 0,
            lost: 0,
            since: 0,
            centre: None,
            armed: Loss::Hold,
            armed_at: 0,
            quiet: 0,
            quiet_at: 0,
            result: Loss::Hold,
            stray: false,
            judged: false,
        }
    }
}

impl LossGate {
    pub fn state(&self) -> Loss {
        self.result
    }

    /// The last Over verdict had no sign of a full link behind it.
    pub fn unexplained(&self) -> bool {
        self.stray
    }

    /// Verdict for probe results: before the first window closes, no loss so far is good enough.
    pub fn for_probes(&self) -> Loss {
        if !self.judged && self.lost == 0 {
            Loss::Clear
        } else {
            self.result
        }
    }

    fn arm(&mut self, loss: f64, verdict: Loss, now: Micros) -> Loss {
        self.centre = Some(loss);
        self.armed_at = now;
        self.quiet = 0;
        self.armed = verdict;
        verdict
    }

    fn band(&mut self, loss: f64, now: Micros) -> Loss {
        let Some(centre) = self.centre else {
            return if loss <= 0.0 { Loss::Clear } else { self.arm(loss, Loss::Hold, now) };
        };
        if loss >= centre + 0.05 {
            return self.arm(loss, if loss >= 0.08 { Loss::Over } else { Loss::Hold }, now);
        }
        if loss <= (centre - 0.03).max(0.0) {
            if self.quiet == 0 || now - self.quiet_at >= 1_000_000 {
                self.quiet_at = now;
                self.quiet += 1;
            }
            if self.quiet > 3 {
                self.centre = None;
                self.quiet = 0;
                return Loss::Clear;
            }
        } else {
            self.quiet = 0;
        }
        if now - self.armed_at >= 1_000_000 {
            Loss::Clear
        } else {
            self.armed
        }
    }

    fn judge(&mut self, pressure: Pressure, now: Micros) -> Loss {
        self.stray = false;
        if self.sent < 20 {
            return Loss::Hold;
        }
        let pressure = if self.sent < 500 { Pressure::Idle } else { pressure };
        let detected = pressure == Pressure::Detected;
        let loss = self.lost as f64 / self.sent as f64;
        if loss >= 0.2 {
            self.stray = !detected;
            return Loss::Over;
        }
        let band = self.band(loss, now);
        if detected && loss >= 0.03 {
            return Loss::Over;
        }
        if band == Loss::Over {
            self.stray = true;
            return band;
        }
        if pressure == Pressure::Idle {
            band
        } else {
            Loss::Hold
        }
    }

    pub fn add(&mut self, packets: i64, losses: i64, now: Micros, pressure: Pressure) {
        if packets <= 0 {
            return;
        }
        let slot = now / 500_000;
        match self.window {
            None => self.since = now,
            Some(w) if w != slot && (self.sent >= 20 || now - self.since >= 1_000_000) => {
                self.result = self.judge(pressure, now);
                self.judged = true;
                self.sent = 0;
                self.lost = 0;
                self.since = now;
            }
            _ => {}
        }
        self.window = Some(slot);
        self.sent += packets;
        self.lost += losses;
    }
}

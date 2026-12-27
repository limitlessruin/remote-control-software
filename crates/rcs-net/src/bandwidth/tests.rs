//! The control loop against a simulated drop-tail bottleneck, with video-like traffic.

use super::*;
use crate::feedback::ArrivalRecorder;
use std::collections::VecDeque;

const S: Micros = 1_000_000;
const M: f64 = 1e6;

struct Path {
    /// Bottleneck rate and one-way propagation delay at a given second.
    rate: fn(f64) -> f64,
    delay: fn(f64) -> Micros,
    buffer: Micros,
    loss: f64,
    /// Share of the target the application uses.
    demand: fn(f64) -> f64,
    reports: fn(f64) -> bool,
}

const PLAIN: Path = Path {
    rate: |_| 20.0 * M,
    delay: |_| 20_000,
    buffer: 300_000,
    loss: 0.0,
    demand: |_| 1.0,
    reports: |_| true,
};

struct Run {
    /// (second, rate for new media, queue in ms), every 10 ms.
    trace: Vec<(f64, f64, f64)>,
    lost: Vec<(f64, bool)>,
    /// (second, latency in ms of a frame produced now, waiting at the sender included).
    latency: Vec<(f64, f64)>,
}

impl Run {
    fn mean(&self, from: f64, pick: fn(&(f64, f64, f64)) -> f64) -> f64 {
        let v: Vec<f64> = self.trace.iter().filter(|t| t.0 >= from).map(pick).collect();
        v.iter().sum::<f64>() / v.len() as f64
    }
    fn rate(&self, from: f64) -> f64 {
        self.mean(from, |t| t.1) / M
    }
    fn queue(&self, from: f64) -> f64 {
        self.mean(from, |t| t.2)
    }
    fn loss(&self, from: f64) -> f64 {
        let v: Vec<bool> = self.lost.iter().filter(|t| t.0 >= from).map(|t| t.1).collect();
        v.iter().filter(|l| **l).count() as f64 / v.len().max(1) as f64
    }
    /// Seconds after `from` until frames are never late again.
    fn late_until(&self, from: f64) -> f64 {
        self.latency.iter().rev().find(|t| t.1 > 120.0).map_or(0.0, |t| (t.0 - from).max(0.0))
    }
    /// Seconds after `from` until the rate reaches `goal` Mbps.
    fn reached(&self, from: f64, goal: f64) -> f64 {
        self.trace.iter().find(|t| t.0 >= from && t.1 >= goal * M).map_or(f64::INFINITY, |t| t.0 - from)
    }
}

fn run(path: &Path, start: f64, high: f64, seconds: i64) -> Run {
    let mut c = BandwidthControl::new(500_000, (start * M) as i64, (high * M) as i64, 0);
    let mut recorder = ArrivalRecorder::default();
    let (mut flight, mut back) = (VecDeque::new(), VecDeque::new());
    let (mut free, mut waiting, mut budget) = (0i64, 0i64, 0f64);
    let mut random = 1u64;
    let mut out = Run { trace: Vec::new(), lost: Vec::new(), latency: Vec::new() };
    const PACKET: i64 = 1162;
    const STEP: Micros = 250;
    for now in (0..seconds * S).step_by(STEP as usize) {
        let sec = now as f64 / 1e6;
        if now % 16_750 == 0 {
            // 60 frames a second; every 180th is a keyframe four times the size.
            let share = if (now / 16_750) % 180 == 0 { 4.0 } else { 0.98 };
            let size = c.media_rate() as f64 * (path.demand)(sec) * share / 60.0 / 8.0;
            // Like the media link, leave frames out while too much is waiting.
            if waiting * 8 * 10 < c.pacing() * 4 {
                waiting += (size as i64).max(200);
            }
        }
        let mut send = |c: &mut BandwidthControl, size: i64, media, cluster| {
            let seq = c.sent(now, size, media, cluster);
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            free = free.max(now);
            let lost = free - now > path.buffer || ((random >> 33) as f64 / (1u64 << 31) as f64) < path.loss;
            out.lost.push((sec, lost));
            if !lost {
                free += (size as f64 * 8e6 / (path.rate)(sec)) as i64;
                flight.push_back((free + (path.delay)(sec), seq));
            }
        };
        if waiting > 0 {
            c.offer(waiting.min(PACKET));
        }
        while let Some(id) = c.probe_due(now) {
            let size = if waiting > 0 { waiting.min(PACKET) } else { PACKET };
            send(&mut c, size, waiting > 0, Some(id));
            waiting = (waiting - PACKET).max(0);
        }
        let pacing = c.pacing() as f64;
        budget = (budget + pacing * STEP as f64 / 1e6).min(pacing * 0.005);
        while waiting > 0 && budget > 0.0 && c.probing().is_none() {
            let size = waiting.min(PACKET);
            send(&mut c, size, true, None);
            waiting -= size;
            budget -= size as f64 * 8.0;
        }
        while flight.front().is_some_and(|f: &(i64, u16)| f.0 <= now) {
            let (at, seq) = flight.pop_front().unwrap();
            recorder.receive(seq, at);
        }
        let rtt = 2 * (path.delay)(sec) + (free - now).max(0);
        if now % 50_000 == 0 {
            for r in recorder.take_reports() {
                back.push_back((now + (path.delay)(sec), r));
            }
        }
        while back.front().is_some_and(|b: &(i64, bytes::Bytes)| b.0 <= now) {
            let f = Feedback::decode(back.pop_front().unwrap().1).unwrap();
            if (path.reports)(sec) {
                c.feedback(&f, now, rtt);
            }
        }
        if now % 25_000 == 0 {
            c.tick(now, rtt);
        }
        if now % 10_000 == 0 {
            let queue = (free - now).max(0) as f64 / 1000.0;
            out.trace.push((sec, c.media_rate() as f64, queue));
            out.latency.push((sec, queue + waiting as f64 * 8000.0 / (path.rate)(sec)));
        }
    }
    out
}

#[test]
fn starts_fast_and_stays_below_the_link() {
    for (link, high) in [(20.0, 30.0), (6.0, 14.0), (3.0, 14.0)] {
        let rate: fn(f64) -> f64 = match link as i64 {
            20 => |_| 20.0 * M,
            6 => |_| 6.0 * M,
            _ => |_| 3.0 * M,
        };
        let r = run(&Path { rate, ..PLAIN }, high / 4.0, high, 60);
        let (t, rate, queue) = (r.reached(0.0, 0.8 * link), r.rate(30.0), r.queue(30.0));
        println!("link {link}M: 80% after {t:.1} s, then {rate:.2} Mbps, queue {queue:.1} ms");
        assert!(t < 10.0 && rate > 0.75 * link && rate < 1.1 * link && queue < 40.0);
    }
}

#[test]
fn unlimited_link_reaches_the_maximum_at_once() {
    let r = run(&Path { rate: |_| 500.0 * M, ..PLAIN }, 3.5, 14.0, 20);
    println!("fast link: 13 of 14 Mbps after {:.2} s", r.reached(0.0, 13.0));
    assert!(r.reached(0.0, 13.0) < 0.3 && r.rate(1.0) > 13.5);
}

#[test]
fn a_shrinking_link_never_keeps_a_standing_queue() {
    let mut failed = Vec::new();
    let steps: [(&str, fn(f64) -> f64, f64); 4] = [
        ("8 to 5", |t| if t < 30.0 { 8.0 * M } else { 5.0 * M }, 5.0),
        ("8 to 3", |t| if t < 30.0 { 8.0 * M } else { 3.0 * M }, 3.0),
        ("30 to 10", |t| if t < 30.0 { 30.0 * M } else { 10.0 * M }, 10.0),
        ("4 to 2", |t| if t < 30.0 { 4.0 * M } else { 2.0 * M }, 2.0),
    ];
    for (name, rate, after) in steps {
        for buffer in [100, 300, 600, 1000] {
            let r = run(&Path { rate, buffer: buffer * 1000, ..PLAIN }, 4.0, 32.0, 75);
            // Judged from four seconds after the drop.
            let (mbps, queue, loss) = (r.rate(34.0), r.queue(34.0), 100.0 * r.loss(34.0));
            let late = r.late_until(30.0);
            println!("{name}M, buffer {buffer} ms: late for {late:.1} s, {mbps:.2} Mbps, queue {queue:.0} ms, loss {loss:.1}%");
            if mbps < 0.6 * after || mbps > 1.1 * after || queue > 60.0 || loss > 5.0 || late > 3.0 {
                failed.push(format!("{name}/{buffer}"));
            }
        }
    }
    assert!(failed.is_empty(), "did not settle: {failed:?}");
}

#[test]
fn loss_from_a_full_queue_cuts_below_the_delivered_rate_at_once() {
    let after = |full| {
        let mut r = RateController::new(500_000, 8_000_000, 14_000_000);
        for now in [S, S + S / 4] {
            r.update(Usage::Normal, Loss::Over, true, full, Some(5.0 * M), now, 50_000);
        }
        r.bps() as f64 / M
    };
    println!("8M target, 5M delivered: {:.2} with a full queue, {:.2} without", after(true), after(false));
    assert!(after(true) < 4.6 && after(false) > 6.5);
}

#[test]
fn random_loss_does_not_ruin_the_rate() {
    let r = run(&Path { rate: |_| 8.0 * M, loss: 0.04, ..PLAIN }, 4.0, 14.0, 60);
    println!("4% random loss on 8M: {:.2} Mbps, queue {:.0} ms", r.rate(20.0), r.queue(20.0));
    assert!(r.rate(20.0) > 5.0);
}

#[test]
fn a_longer_path_is_not_mistaken_for_a_queue() {
    let r = run(&Path { delay: |t| if t < 20.0 { 20_000 } else { 100_000 }, ..PLAIN }, 4.0, 14.0, 60);
    let worst = r.trace.iter().filter(|t| t.0 >= 26.0).map(|t| t.1).fold(f64::INFINITY, f64::min) / M;
    println!("path 80 ms longer: at least {worst:.2} Mbps from 6 s after the change");
    assert!(worst > 9.0);
}

#[test]
fn probing_finds_bandwidth_while_the_desktop_is_idle() {
    let path = Path {
        rate: |t| if t < 20.0 { 3.0 * M } else { 20.0 * M },
        demand: |t| if (20.0..50.0).contains(&t) { 0.03 } else { 1.0 },
        ..PLAIN
    };
    let r = run(&path, 3.5, 14.0, 75);
    let before = r.trace.iter().find(|t| t.0 >= 20.0).unwrap().1 / M;
    let again = r.reached(50.0, 10.0);
    println!("idle: {before:.1} Mbps before, 10 Mbps {again:.1} s after motion returns, queue {:.0} ms", r.queue(50.0));
    assert!(before < 3.5 && again < 3.0 && r.queue(50.0) < 40.0);
}

#[test]
fn backs_off_when_reports_stop() {
    let r = run(&Path { reports: |t| !(10.0..16.0).contains(&t), ..PLAIN }, 4.0, 14.0, 40);
    let silent = r.trace.iter().find(|t| t.0 >= 15.9).unwrap().1 / M;
    println!("silence: down to {silent:.2} Mbps, 10 Mbps again after {:.1} s", r.reached(16.0, 10.0));
    assert!(silent < 1.0 && r.reached(16.0, 10.0) < 1.0);
}

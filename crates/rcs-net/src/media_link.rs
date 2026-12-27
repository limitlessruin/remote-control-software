//! Paces media to one client at the estimated bandwidth.

use crate::bandwidth::{BandwidthControl, Micros};
use crate::feedback::{padding, stamp, Feedback};
use crate::quic_rate;
use bytes::Bytes;
use quinn::Connection;
use rcs_protocol::{DEFAULT_MAX_FRAGMENT_PAYLOAD, MEDIA_HEADER_LEN};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Sequence number, QUIC framing and encryption, UDP and IPv4 headers.
const OVERHEAD: i64 = 2 + 28 + 28;
/// Audio including headers; reserved on top of the video limit.
const PCM_BPS: i64 = 1_650_000;
const OPUS_BPS: i64 = 210_000;
const MIN_BPS: i64 = 500_000;
const MIN_VIDEO_BPS: i64 = 300_000;
const TICK: Micros = 25_000;
/// Video waiting longer than this is not worth adding to.
const MAX_BACKLOG: f64 = 0.4;
const LOW_BACKLOG: f64 = 0.05;

fn wire(len: usize) -> i64 {
    len as i64 + OVERHEAD
}

/// Video payload as a share of what it takes on the wire.
fn payload_share() -> f64 {
    let payload = DEFAULT_MAX_FRAGMENT_PAYLOAD as f64;
    payload / (payload + (MEDIA_HEADER_LEN as i64 + OVERHEAD) as f64)
}

/// Total rate needed for the highest video bitrate.
fn total_for(video_kbps: u32, opus: bool) -> i64 {
    let audio = if opus { OPUS_BPS } else { PCM_BPS };
    (f64::from(video_kbps) * 1000.0 / payload_share()) as i64 + audio
}

#[derive(Default)]
struct Queue {
    audio: VecDeque<Bytes>,
    video: VecDeque<(Bytes, Instant)>,
    video_bytes: i64,
    /// Frames were left out, so nothing can be decoded before the next keyframe.
    broken: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Notify,
    /// Highest video bitrate, set by the host application.
    max_kbps: Arc<AtomicU32>,
    video_bps: AtomicU64,
    pacing_bps: AtomicU64,
    heard: AtomicBool,
    closed: AtomicBool,
}

/// Queue in front of a connection. A background task empties it at the right speed.
#[derive(Clone)]
pub struct MediaLink {
    shared: Arc<Shared>,
}

impl MediaLink {
    /// `request_keyframe` is called when frames had to be left out.
    pub fn spawn(
        conn: Connection,
        max_kbps: Arc<AtomicU32>,
        opus: bool,
        request_keyframe: impl Fn() + Send + 'static,
    ) -> Self {
        let high = total_for(max_kbps.load(Ordering::Relaxed), opus);
        // A quarter of the limit starts well on slow links; the first probes go up to six times that.
        let control = BandwidthControl::new(MIN_BPS, (high / 4).max(1_000_000), high, 0);
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            wake: Notify::new(),
            max_kbps,
            video_bps: AtomicU64::new(0),
            pacing_bps: AtomicU64::new(0),
            heard: AtomicBool::new(true),
            closed: AtomicBool::new(false),
        });
        let mut pump = Pump {
            conn,
            shared: shared.clone(),
            control,
            opus,
            epoch: Instant::now(),
            idle: true,
            budget: 0.0,
            refilled: 0,
            ticked: 0,
            audio: (0, 0, 0.0),
        };
        pump.publish();
        tokio::spawn(async move {
            pump.run(request_keyframe).await;
        });
        Self { shared }
    }

    pub fn push_audio(&self, packets: &[Bytes]) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        self.shared.queue.lock().unwrap().audio.extend(packets.iter().cloned());
        self.shared.wake.notify_one();
    }

    pub fn push_video(&self, packets: &[Bytes], is_keyframe: bool) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let mut q = self.shared.queue.lock().unwrap();
        // Frames already waiting are still sent: dropping a keyframe half way would leave
        // the client without any picture on a slow link.
        if q.backlog(self.shared.pacing_bps.load(Ordering::Relaxed)) > MAX_BACKLOG {
            q.broken = true;
        } else if is_keyframe {
            q.broken = false;
        }
        if q.broken {
            return;
        }
        q.video_bytes += packets.iter().map(|p| wire(p.len())).sum::<i64>();
        let queued = Instant::now();
        q.video.extend(packets.iter().cloned().map(|p| (p, queued)));
        drop(q);
        self.shared.wake.notify_one();
    }

    /// False while the client does not report anything, for example because it lost its network.
    pub fn is_heard(&self) -> bool {
        self.shared.heard.load(Ordering::Relaxed)
    }

    /// The video bitrate this client can take.
    pub fn video_kbps(&self) -> Option<u32> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return None;
        }
        let pacing = self.shared.pacing_bps.load(Ordering::Relaxed);
        let scale = self.shared.queue.lock().unwrap().encoder_scale(Instant::now(), pacing);
        let target = self.shared.video_bps.load(Ordering::Relaxed);
        let scaled = (target as f64 * scale) as u64;
        Some((scaled.max(target.min(MIN_VIDEO_BPS as u64)) / 1000) as u32)
    }
}

impl Queue {
    // Give the oldest frame 100 ms including its remaining transmission time.
    // Reduce new encoder input instead of exceeding the congestion controller's rate.
    fn encoder_scale(&self, now: Instant, pacing: u64) -> f64 {
        let Some((_, queued)) = self.video.front() else { return 1.0 };
        let remaining = (0.100 - now.duration_since(*queued).as_secs_f64()).max(0.0);
        let backlog = self.backlog(pacing);
        if backlog <= remaining {
            1.0
        } else {
            (remaining / backlog).max(0.5)
        }
    }

    /// Seconds until the waiting video has left.
    fn backlog(&self, pacing_bps: u64) -> f64 {
        self.video_bytes as f64 * 8.0 / (pacing_bps.max(1) as f64)
    }

    fn pop(&mut self) -> Option<(Bytes, bool)> {
        if let Some(p) = self.audio.pop_front() {
            return Some((p, true));
        }
        let (p, _) = self.video.pop_front()?;
        self.video_bytes -= wire(p.len());
        Some((p, false))
    }
}

struct Pump {
    conn: Connection,
    shared: Arc<Shared>,
    control: BandwidthControl,
    opus: bool,
    epoch: Instant,
    idle: bool,
    budget: f64, // bits
    refilled: Micros,
    ticked: Micros,
    audio: (i64, Micros, f64), // bytes since, start of the measurement, bit/s
}

impl Pump {
    fn now(&self) -> Micros {
        self.epoch.elapsed().as_micros() as Micros
    }

    fn rtt(&self) -> Micros {
        self.conn.rtt().as_micros() as Micros
    }

    async fn run(&mut self, request_keyframe: impl Fn()) {
        let mut asked: Option<Instant> = None;
        loop {
            let now = self.now();
            if now - self.ticked >= TICK {
                self.ticked = now;
                self.tick(now);
                let drained = {
                    let q = self.shared.queue.lock().unwrap();
                    q.broken && q.backlog(self.shared.pacing_bps.load(Ordering::Relaxed)) < LOW_BACKLOG
                };
                if drained && self.control.heard() && asked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                    asked = Some(Instant::now());
                    request_keyframe();
                }
            }
            let Some(wait) = self.send_due() else { break };
            let conn = self.conn.clone();
            let shared = self.shared.clone();
            tokio::select! {
                datagram = conn.read_datagram() => match datagram {
                    Ok(d) => {
                        if let Some(f) = Feedback::decode(d) {
                            let (now, rtt) = (self.now(), self.rtt());
                            self.control.feedback(&f, now, rtt);
                            self.publish();
                        }
                    }
                    Err(_) => break,
                },
                _ = shared.wake.notified() => {}
                // Probe packets are fractions of a millisecond apart, finer than timers are.
                _ = tokio::task::yield_now(), if self.control.probing().is_some() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
        self.shared.closed.store(true, Ordering::Relaxed);
        *self.shared.queue.lock().unwrap() = Queue::default();
    }

    fn tick(&mut self, now: Micros) {
        let high = total_for(self.shared.max_kbps.load(Ordering::Relaxed), self.opus);
        self.control.set_high(high, now);
        let rtt = self.rtt();
        self.control.tick(now, rtt);
        if now - self.audio.1 >= 1_000_000 {
            self.audio = (0, now, self.audio.0 as f64 * 8e6 / (now - self.audio.1) as f64);
        }
        self.publish();
    }

    fn publish(&self) {
        let media = self.control.media_rate();
        let max = i64::from(self.shared.max_kbps.load(Ordering::Relaxed)) * 1000;
        let video = ((media as f64 - self.audio.2) * payload_share()) as i64;
        let video = video.clamp(MIN_VIDEO_BPS.min(max), max);
        self.shared.video_bps.store(video as u64, Ordering::Relaxed);
        self.shared.heard.store(self.control.heard(), Ordering::Relaxed);
        let pacing = self.control.pacing();
        self.shared.pacing_bps.store(pacing as u64, Ordering::Relaxed);
        quic_rate::set_rate(&self.conn, (2 * pacing).max(self.control.probing().unwrap_or(0)));
    }

    fn send(&mut self, packet: &[u8], now: Micros, media: bool, cluster: Option<u32>) -> bool {
        let seq = self.control.sent(now, wire(packet.len()), media, cluster);
        self.conn.send_datagram(stamp(packet, seq)).is_ok() || self.conn.close_reason().is_none()
    }

    /// Sends what may go now. Returns how long to wait, or None if the connection is gone.
    fn send_due(&mut self) -> Option<Duration> {
        loop {
            let now = self.now();
            let rate = self.shared.pacing_bps.load(Ordering::Relaxed) as f64;
            let mut q = self.shared.queue.lock().unwrap();
            let next = q.audio.front().or_else(|| q.video.front().map(|(p, _)| p)).map(|p| wire(p.len()));
            // Unused time is not saved up beyond a small burst. While packets wait, a longer
            // span makes up for coarse timers.
            let burst = if self.idle || next.is_none() { 0.0 } else { 0.02 };
            self.idle = next.is_none();
            self.budget = (self.budget + rate * (now - self.refilled) as f64 / 1e6).min(rate * burst);
            self.refilled = now;

            if let Some(bytes) = next {
                self.control.offer(bytes);
            }
            if let Some(cluster) = self.control.probe_due(now) {
                if self.control.probing().is_some_and(|p| p as f64 > 2.0 * rate) {
                    quic_rate::set_rate(&self.conn, self.control.probing().unwrap_or(0));
                }
                let packet = q.pop();
                drop(q);
                let (packet, media) = match packet {
                    Some((p, audio)) => {
                        self.count(&p, audio);
                        (p, true)
                    }
                    None => (padding(MEDIA_HEADER_LEN + DEFAULT_MAX_FRAGMENT_PAYLOAD).into(), false),
                };
                if !self.send(&packet, now, media, Some(cluster)) {
                    return None;
                }
                continue;
            }
            // Audio never waits; it is small and late audio is audible. During a probe other
            // packets would compete with it and spoil the result.
            if next.is_none() || self.control.probing().is_some() || (q.audio.is_empty() && self.budget < 0.0) {
                let wait = match next {
                    Some(_) => Duration::from_secs_f64((-self.budget / rate.max(1.0)).clamp(0.001, 0.02)),
                    None => Duration::from_micros((self.ticked + TICK - now).clamp(1_000, TICK) as u64),
                };
                return Some(wait);
            }
            let (packet, audio) = q.pop()?;
            drop(q);
            self.count(&packet, audio);
            if !self.send(&packet, now, true, None) {
                return None;
            }
        }
    }

    fn count(&mut self, packet: &Bytes, audio: bool) {
        self.budget -= wire(packet.len()) as f64 * 8.0;
        if audio {
            self.audio.0 += wire(packet.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_video_reduces_encoder_input_until_drained() {
        let mut q = Queue::default();
        let now = Instant::now();
        let rate = 800_000;
        let data = Bytes::from_static(b"frame");
        q.video_bytes = wire(data.len());
        q.video.push_back((data, now));
        assert_eq!(q.encoder_scale(now, rate), 1.0);
        assert_eq!(q.encoder_scale(now + Duration::from_millis(110), rate), 0.5);
        q.audio.push_back(Bytes::from_static(b"audio"));
        assert!(q.pop().unwrap().1);
        assert!(!q.pop().unwrap().1);
        assert_eq!(q.video_bytes, 0);
        assert_eq!(q.encoder_scale(now + Duration::from_millis(110), rate), 1.0);
    }
}

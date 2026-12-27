//! Lets the media link decide how fast a QUIC connection may send.

use quinn::congestion::{Controller, ControllerFactory, CubicConfig};
use quinn::Connection;
use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Behaves as CUBIC until a media link sets a rate. From then on the media link paces the
/// connection, and the window only stops a runaway sender.
#[derive(Default)]
pub struct MediaRateConfig {
    cubic: Arc<CubicConfig>,
}

impl ControllerFactory for MediaRateConfig {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(MediaRate {
            cubic: self.cubic.clone().build(now, current_mtu),
            bps: Arc::new(AtomicU64::new(0)),
            rtt: Duration::from_millis(100),
        })
    }
}

struct MediaRate {
    cubic: Box<dyn Controller>,
    bps: Arc<AtomicU64>,
    rtt: Duration,
}

/// Sets the highest rate the media link is going to send at.
pub fn set_rate(conn: &Connection, bps: i64) {
    // The state is a copy, but copies share the rate.
    if let Ok(state) = conn.congestion_state().into_any().downcast::<MediaRate>() {
        state.bps.store(bps.max(0) as u64, Ordering::Relaxed);
    }
}

impl Controller for MediaRate {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.cubic.on_sent(now, bytes, last_packet_number);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &quinn_proto::RttEstimator,
    ) {
        self.rtt = rtt.get();
        self.cubic.on_ack(now, sent, bytes, app_limited, rtt);
    }

    fn on_end_acks(&mut self, now: Instant, in_flight: u64, app_limited: bool, largest: Option<u64>) {
        self.cubic.on_end_acks(now, in_flight, app_limited, largest);
    }

    fn on_congestion_event(&mut self, now: Instant, sent: Instant, persistent: bool, lost_bytes: u64) {
        self.cubic.on_congestion_event(now, sent, persistent, lost_bytes);
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.cubic.on_mtu_update(new_mtu);
    }

    fn window(&self) -> u64 {
        match self.bps.load(Ordering::Relaxed) {
            0 => self.cubic.window(),
            // Twice what is in flight at this rate, plus 250 ms of queue on the way.
            bps => {
                let seconds = self.rtt.as_secs_f64() + 0.25;
                ((bps as f64 / 8.0 * seconds * 2.0) as u64).max(64 * 1024)
            }
        }
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(MediaRate { cubic: self.cubic.clone_box(), bps: self.bps.clone(), rtt: self.rtt })
    }

    fn initial_window(&self) -> u64 {
        self.cubic.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

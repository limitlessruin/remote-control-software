//! Per-packet sequence numbers and arrival reports for media datagrams.
//!
//! Both are invisible to peers that do not know them: the sequence number trails the payload
//! length given in the media header, and unknown datagram kinds are skipped.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use rcs_protocol::{MEDIA_FLAG_SEQUENCED, MEDIA_HEADER_LEN, MEDIA_KIND_FEEDBACK, MEDIA_KIND_PADDING};
use std::collections::{BTreeMap, VecDeque};

/// Microseconds on a local monotonic clock.
pub type Micros = i64;

const TICK: i64 = 50;
const LOST: i16 = i16::MIN;
const MAX_ENTRIES: usize = 500;
const FEEDBACK_HEADER_LEN: usize = 14;

/// Copies a media datagram and appends its transport sequence number.
pub fn stamp(packet: &[u8], seq: u16) -> Bytes {
    let mut buf = BytesMut::with_capacity(packet.len() + 2);
    buf.extend_from_slice(packet);
    buf[2] |= MEDIA_FLAG_SEQUENCED;
    buf.put_u16(seq);
    buf.freeze()
}

/// A datagram without content that only fills up a probe.
pub fn padding(len: usize) -> Vec<u8> {
    let mut out = vec![0; len.max(MEDIA_HEADER_LEN)];
    out[0] = MEDIA_KIND_PADDING;
    out
}

pub fn sequence_of(datagram: &[u8]) -> Option<u16> {
    let n = datagram.len();
    (n >= MEDIA_HEADER_LEN + 2 && datagram[0] <= MEDIA_KIND_PADDING && datagram[2] & MEDIA_FLAG_SEQUENCED != 0)
        .then(|| u16::from_be_bytes([datagram[n - 2], datagram[n - 1]]))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Feedback {
    pub base: u16,
    /// Arrival time on the receiver's clock, or None if the packet has not arrived.
    pub arrivals: Vec<Option<Micros>>,
}

impl Feedback {
    /// Encodes as many leading entries as fit and returns how many that were.
    fn encode(&self) -> (Bytes, usize) {
        let first = self.arrivals.iter().flatten().next().copied().unwrap_or(0) / TICK;
        let mut clock = first;
        let mut entries = Vec::new();
        for a in self.arrivals.iter().take(MAX_ENTRIES) {
            let Some(a) = a else {
                entries.push(LOST);
                continue;
            };
            let delta = a / TICK - clock;
            if delta <= i64::from(LOST) || delta > i64::from(i16::MAX) {
                break;
            }
            entries.push(delta as i16);
            clock += delta;
        }
        let mut buf = BytesMut::with_capacity(FEEDBACK_HEADER_LEN + entries.len() * 2);
        buf.put_u8(MEDIA_KIND_FEEDBACK);
        buf.put_u8(0);
        buf.put_u16(self.base);
        buf.put_u16(entries.len() as u16);
        buf.put_u64(first as u64);
        for e in &entries {
            buf.put_i16(*e);
        }
        (buf.freeze(), entries.len())
    }

    pub fn decode(mut data: Bytes) -> Option<Self> {
        if data.len() < FEEDBACK_HEADER_LEN || data.get_u8() != MEDIA_KIND_FEEDBACK {
            return None;
        }
        data.advance(1);
        let base = data.get_u16();
        let count = usize::from(data.get_u16());
        let mut clock = i64::try_from(data.get_u64()).ok().filter(|c| *c < i64::MAX / TICK / 2)?;
        if count > MAX_ENTRIES || data.len() < count * 2 {
            return None;
        }
        let arrivals = (0..count)
            .map(|_| match data.get_i16() {
                LOST => None,
                delta => {
                    clock += i64::from(delta);
                    Some(clock * TICK)
                }
            })
            .collect();
        Some(Self { base, arrivals })
    }
}

/// Receiver side: collects arrivals and reports each stretch of sequence numbers once.
#[derive(Default)]
pub struct ArrivalRecorder {
    arrivals: BTreeMap<i64, Micros>,
    newest: Option<i64>,
    next: i64,
}

impl ArrivalRecorder {
    pub fn receive(&mut self, seq: u16, now: Micros) {
        let id = match self.newest {
            None => {
                self.next = i64::from(seq);
                i64::from(seq)
            }
            Some(n) => n + i64::from(seq.wrapping_sub(n as u16) as i16),
        };
        self.newest = Some(self.newest.map_or(id, |n| n.max(id)));
        if self.arrivals.contains_key(&id) {
            return;
        }
        self.arrivals.insert(id, now);
        // A late packet is reported again together with what follows it.
        self.next = self.next.min(id);
        while let Some((&old, &at)) = self.arrivals.first_key_value() {
            if old >= self.next || at + 500_000 > now {
                break;
            }
            self.arrivals.pop_first();
        }
    }

    pub fn take_reports(&mut self) -> Vec<Bytes> {
        let mut out = Vec::new();
        while let Some(&last) = self.arrivals.last_key_value().map(|(k, _)| k).filter(|k| **k >= self.next) {
            let from = self.next.max(last - 20_000);
            let arrivals = (from..=last).map(|i| self.arrivals.get(&i).copied()).collect();
            let (bytes, covered) = Feedback { base: from as u16, arrivals }.encode();
            out.push(bytes);
            self.next = from + covered.max(1) as i64;
        }
        out
    }
}

/// What became of one packet. `arrival` is on the receiver's clock.
#[derive(Debug, Clone, Copy)]
pub struct Outcome {
    pub sent: Micros,
    pub arrival: Option<Micros>,
    pub bytes: i64,
    pub cluster: Option<u32>,
}

struct Sent {
    at: Micros,
    bytes: i64,
    cluster: Option<u32>,
    arrived: bool,
    counted: bool,
}

/// Sender side: joins reports with what was sent.
#[derive(Default)]
pub struct SendLedger {
    sent: VecDeque<Sent>,
    first: i64,
    lead: i64,
}

impl SendLedger {
    pub fn add(&mut self, now: Micros, bytes: i64, cluster: Option<u32>) -> u16 {
        while self.sent.len() >= 30_000 || self.sent.front().is_some_and(|s| s.at + 10_000_000 < now) {
            self.sent.pop_front();
            self.first += 1;
        }
        self.sent.push_back(Sent { at: now, bytes, cluster, arrived: false, counted: false });
        (self.first + self.sent.len() as i64 - 1) as u16
    }

    /// Each packet is reported as received at most once and as lost at most once.
    pub fn apply(&mut self, feedback: &Feedback) -> Vec<Outcome> {
        let near = self.lead.max(self.first);
        let base = near + i64::from(feedback.base.wrapping_sub(near as u16) as i16);
        let mut out = Vec::new();
        for (i, arrival) in feedback.arrivals.iter().enumerate() {
            let id = base + i as i64;
            let Some(s) = usize::try_from(id - self.first).ok().and_then(|k| self.sent.get_mut(k)) else {
                continue;
            };
            self.lead = self.lead.max(id);
            if s.arrived || (arrival.is_none() && s.counted) {
                continue;
            }
            s.counted = true;
            s.arrived = arrival.is_some();
            out.push(Outcome { sent: s.at, arrival: *arrival, bytes: s.bytes, cluster: s.cluster });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_cover_loss_reordering_and_wraparound() {
        let mut ledger = SendLedger::default();
        let mut recorder = ArrivalRecorder::default();
        let (mut arrived, mut lost) = (0, 0);
        for i in 0..70_000i64 {
            let seq = ledger.add(i * 1000, 1200, None);
            assert_eq!(seq, i as u16);
            if i % 10 != 9 {
                // Every pair is swapped on the way.
                let shown = if i % 10 < 8 { seq ^ 1 } else { seq };
                recorder.receive(shown, i * 1000 + 123_456);
            }
            if i % 50 == 49 {
                for report in recorder.take_reports() {
                    for o in ledger.apply(&Feedback::decode(report).unwrap()) {
                        match o.arrival {
                            Some(a) => {
                                arrived += 1;
                                assert!((a - o.sent - 123_456).abs() <= 1000 + TICK);
                            }
                            None => lost += 1,
                        }
                    }
                }
            }
        }
        // The very last packet is lost and nothing after it reveals that.
        assert_eq!((arrived, lost), (63_000, 6_999));
    }

    #[test]
    fn late_packets_and_long_gaps_are_reported() {
        let mut r = ArrivalRecorder::default();
        r.receive(65_534, 0);
        r.receive(1, 1000);
        let f = Feedback::decode(r.take_reports().remove(0)).unwrap();
        assert_eq!((f.base, f.arrivals), (65_534, vec![Some(0), None, None, Some(1000)]));
        r.receive(0, 2000);
        r.receive(2, 9_000_000);
        let reports: Vec<_> = r.take_reports().into_iter().map(|b| Feedback::decode(b).unwrap()).collect();
        assert_eq!(reports[0], Feedback { base: 0, arrivals: vec![Some(2000), Some(1000)] });
        assert_eq!(reports[1], Feedback { base: 2, arrivals: vec![Some(9_000_000)] });
        assert!(r.take_reports().is_empty());
        assert!(Feedback::decode(Bytes::from_static(b"\x10\0\0\0\0\x05")).is_none());
    }

    #[test]
    fn sequence_numbers_are_invisible_to_old_receivers() {
        let packet = crate::fragment_media_frame_default(
            rcs_protocol::MediaKind::Video,
            rcs_protocol::MediaCodec::H264AnnexB,
            true,
            7,
            1,
            b"frame",
        )
        .remove(0);
        assert_eq!(sequence_of(&packet), None);
        let stamped = stamp(&packet, 0xBEEF);
        assert_eq!(sequence_of(&stamped), Some(0xBEEF));
        let (header, payload) = rcs_protocol::MediaPacketHeader::decode(stamped).unwrap();
        assert!(header.is_keyframe());
        assert_eq!(&payload[..], b"frame");
        assert_eq!(sequence_of(&stamp(&padding(500), 3)), Some(3));
    }
}

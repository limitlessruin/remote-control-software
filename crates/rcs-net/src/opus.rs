//! Opus for the audio stream: 48 kHz stereo in 10 ms frames.
//!
//! Hosts hand in and clients get 16-bit little-endian PCM; only the network sees Opus.

use crate::fragment::ReassembledFrame;
use rcs_protocol::MediaCodec;
use unsafe_libopus::{
    opus_decode, opus_decoder_create, opus_decoder_destroy, opus_encode, opus_encoder_create,
    opus_encoder_ctl, opus_encoder_destroy, OpusDecoder, OpusEncoder,
    OPUS_APPLICATION_RESTRICTED_LOWDELAY, OPUS_SET_BITRATE_REQUEST, OPUS_SET_COMPLEXITY_REQUEST,
};

const RATE: i32 = 48_000;
const CHANNELS: usize = 2;
/// Samples per channel in a frame.
const SAMPLES: usize = 480;
const FRAME_US: u64 = 10_000;
/// Bytes of PCM in a frame.
pub const FRAME_BYTES: usize = SAMPLES * CHANNELS * 2;
pub const BITRATE: i32 = 128_000;
/// Longer gaps than 50 ms are left silent.
const MAX_CONCEALED: u32 = 5;

pub struct Encoder {
    raw: *mut OpusEncoder,
}

// The state is only reachable through `&mut self`.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new() -> Self {
        let mut error = 0;
        // Low delay looks ahead 2.5 ms instead of 6.5 ms.
        let raw = unsafe {
            opus_encoder_create(RATE, CHANNELS as i32, OPUS_APPLICATION_RESTRICTED_LOWDELAY, &mut error)
        };
        assert!(!raw.is_null() && error == 0, "Opus encoder: error {error}");
        unsafe {
            opus_encoder_ctl!(raw, OPUS_SET_BITRATE_REQUEST, BITRATE);
            opus_encoder_ctl!(raw, OPUS_SET_COMPLEXITY_REQUEST, 10);
        }
        Self { raw }
    }

    /// Encodes one frame of [`FRAME_BYTES`].
    pub fn encode(&mut self, pcm: &[u8]) -> Option<Vec<u8>> {
        if pcm.len() != FRAME_BYTES {
            return None;
        }
        let samples: Vec<i16> = pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let mut out = vec![0; 1000];
        let n = unsafe {
            opus_encode(self.raw, samples.as_ptr(), SAMPLES as i32, out.as_mut_ptr(), out.len() as i32)
        };
        out.truncate(usize::try_from(n).ok().filter(|n| *n > 0)?);
        Some(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.raw) }
    }
}

struct Decoder {
    raw: *mut OpusDecoder,
}

unsafe impl Send for Decoder {}

impl Decoder {
    fn new() -> Self {
        let mut error = 0;
        let raw = unsafe { opus_decoder_create(RATE, CHANNELS as i32, &mut error) };
        assert!(!raw.is_null() && error == 0, "Opus decoder: error {error}");
        Self { raw }
    }

    /// Decodes a packet, or makes up a frame that continues the sound if it was lost.
    fn decode(&mut self, packet: Option<&[u8]>) -> Option<Vec<u8>> {
        let (data, len) = match packet {
            Some([]) => return None,
            Some(p) => (p.as_ptr(), i32::try_from(p.len()).ok()?),
            None => (std::ptr::null(), 0),
        };
        let mut pcm = [0i16; SAMPLES * CHANNELS];
        let n = unsafe { opus_decode(self.raw, data, len, pcm.as_mut_ptr(), SAMPLES as i32, 0) };
        let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
        Some(pcm[..n * CHANNELS].iter().flat_map(|s| s.to_le_bytes()).collect())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.raw) }
    }
}

/// Turns received audio frames into PCM and covers up short gaps.
#[derive(Default)]
pub struct AudioReceiver {
    opus: Option<(Decoder, u32)>, // and the last frame id
}

impl AudioReceiver {
    pub fn receive(&mut self, frame: ReassembledFrame) -> Vec<ReassembledFrame> {
        if frame.codec != MediaCodec::Opus48kStereo {
            return vec![frame];
        }
        let (decoder, last) =
            self.opus.get_or_insert_with(|| (Decoder::new(), frame.frame_id.wrapping_sub(1)));
        let missing = frame.frame_id.wrapping_sub(*last).wrapping_sub(1);
        *last = frame.frame_id;
        let concealed = if missing > MAX_CONCEALED { 0 } else { missing };
        let packets = std::iter::repeat_n(None, concealed as usize).chain([Some(&frame.data[..])]);
        let mut out = Vec::new();
        for (i, packet) in packets.enumerate() {
            if let Some(pcm) = decoder.decode(packet) {
                let early = u64::from(concealed - i as u32) * FRAME_US;
                out.push(ReassembledFrame {
                    codec: MediaCodec::PcmS16Le48kStereo,
                    timestamp_us: frame.timestamp_us.saturating_sub(early),
                    data: pcm.into(),
                    ..frame.clone()
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcs_protocol::MediaKind;

    fn sample(i: usize, channel: usize) -> f64 {
        let t = i as f64 / f64::from(RATE);
        8000.0 * (t * [440.0, 660.0][channel] * std::f64::consts::TAU).sin()
    }

    /// Encodes a second, loses the given frames and returns the frames that come out.
    fn transmit(lost: impl Fn(u32) -> bool) -> (Vec<ReassembledFrame>, usize) {
        let (mut encoder, mut receiver) = (Encoder::new(), AudioReceiver::default());
        let (mut out, mut bytes) = (Vec::new(), 0);
        for id in 0..100u32 {
            let pcm: Vec<u8> = (0..SAMPLES * 2)
                .flat_map(|i| (sample(id as usize * SAMPLES + i / 2, i % 2) as i16).to_le_bytes())
                .collect();
            let packet = encoder.encode(&pcm).unwrap();
            bytes += packet.len();
            if !lost(id) {
                out.extend(receiver.receive(ReassembledFrame {
                    kind: MediaKind::Audio,
                    codec: MediaCodec::Opus48kStereo,
                    is_keyframe: false,
                    frame_id: id,
                    timestamp_us: 1_000_000 + u64::from(id) * FRAME_US,
                    data: packet.into(),
                }));
            }
        }
        (out, bytes)
    }

    /// Signal to noise ratio in dB, after the encoder's delay of 120 samples.
    fn quality(frames: &[ReassembledFrame]) -> f64 {
        let pcm: Vec<f64> = frames
            .iter()
            .flat_map(|f| f.data.chunks_exact(2).map(|b| f64::from(i16::from_le_bytes([b[0], b[1]]))))
            .collect();
        let (mut signal, mut noise) = (0.0, 0.0);
        for i in 4800..pcm.len() {
            let want = sample(i / 2 - 120, i % 2);
            signal += want * want;
            noise += (want - pcm[i]) * (want - pcm[i]);
        }
        10.0 * (signal / noise).log10()
    }

    #[test]
    fn keeps_quality_at_a_tenth_of_the_size() {
        let (frames, bytes) = transmit(|_| false);
        println!("{} kbps, {:.1} dB", bytes * 8 / 1000, quality(&frames));
        assert_eq!(frames.len(), 100);
        assert!(frames.iter().all(|f| f.data.len() == FRAME_BYTES && f.codec == MediaCodec::PcmS16Le48kStereo));
        assert!(bytes * 8 < 150_000 && quality(&frames) > 25.0);
    }

    #[test]
    fn covers_up_short_gaps_only() {
        let (frames, _) = transmit(|id| id % 20 == 10);
        println!("5% lost: {:.1} dB", quality(&frames));
        assert_eq!(frames.len(), 100);
        assert!(frames.iter().zip(0u64..).all(|(f, i)| f.timestamp_us == 1_000_000 + i * FRAME_US));
        // Silence in the gaps would give 13 dB.
        assert!(quality(&frames) > 16.0);
        assert_eq!(transmit(|id| (50..56).contains(&id)).0.len(), 94);
    }

    #[test]
    fn broken_packets_are_skipped() {
        let mut receiver = AudioReceiver::default();
        let good = transmit(|_| false).0[0].clone();
        let mut random = 1u32;
        for id in 0..2000 {
            let data: Vec<u8> = (0..id % 300)
                .map(|_| {
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (random >> 24) as u8
                })
                .collect();
            let frame =
                ReassembledFrame { codec: MediaCodec::Opus48kStereo, frame_id: id, data: data.into(), ..good.clone() };
            for f in receiver.receive(frame) {
                assert!(f.data.len() <= FRAME_BYTES);
            }
        }
    }
}

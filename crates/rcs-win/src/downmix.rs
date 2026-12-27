//! Folds surround sound down to stereo.

use crate::resample::Stereo;

const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// How fast the limiter returns to full volume: about 200 ms at 48 kHz.
const RELEASE: f32 = 1e-4;

pub struct Downmix {
    /// Share of every device channel in the left and right output.
    gains: Vec<Stereo>,
    volume: f32,
}

impl Downmix {
    /// `mask` tells which speakers the channels belong to (`dwChannelMask`), 0 if unknown.
    pub fn new(channels: usize, mask: u32) -> Self {
        let mask = if mask.count_ones() as usize == channels { mask } else { usual_mask(channels) };
        let gains = match channels {
            0 | 1 => vec![[1.0, 1.0]],
            2 => vec![[1.0, 0.0], [0.0, 1.0]],
            // Channels are stored in the order of their bits.
            _ => (0..32)
                .filter(|bit| mask >> bit & 1 == 1)
                .map(speaker)
                .chain(std::iter::repeat([0.0; 2]))
                .take(channels)
                .collect(),
        };
        Self { gains, volume: 1.0 }
    }

    /// Mixes one sample of every channel.
    pub fn mix(&mut self, samples: impl Iterator<Item = f32>) -> Stereo {
        let mut out = [0.0; 2];
        for (sample, gain) in samples.zip(&self.gains) {
            out[0] += sample * gain[0];
            out[1] += sample * gain[1];
        }
        if self.gains.len() <= 2 {
            return out;
        }
        // Several loud channels can add up to more than fits. Turning down the volume for a
        // moment is far less audible than clipping, and leaves everything else at full level.
        let peak = out[0].abs().max(out[1].abs());
        self.volume += (1.0 - self.volume) * RELEASE;
        if peak * self.volume > 1.0 {
            self.volume = 1.0 / peak;
        }
        out.map(|v| v * self.volume)
    }
}

/// Left and right share of the speaker at a bit position of `dwChannelMask`.
fn speaker(bit: u32) -> Stereo {
    match bit {
        0 => [1.0, 0.0],                              // front left
        1 => [0.0, 1.0],                              // front right
        2 => [HALF_POWER; 2],                         // front centre
        4 | 6 | 9 | 12 | 15 => [HALF_POWER, 0.0],     // back, front of centre, side, top: left
        5 | 7 | 10 | 14 | 17 => [0.0, HALF_POWER],    // the same: right
        8 | 11 | 13 | 16 => [0.5; 2],                 // back centre and top centres
        _ => [0.0; 2],                                // subwoofer (3) and unknown
    }
}

fn usual_mask(channels: usize) -> u32 {
    match channels {
        3 => 0x00B, // 2.1
        4 => 0x033, // quad
        5 => 0x037, // 5.0
        6 => 0x03F, // 5.1
        8 => 0x63F, // 7.1
        _ => 0x003, // only the front pair is certain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a single channel at level 0.5 contributes.
    fn solo(channels: usize, mask: u32, channel: usize) -> Stereo {
        Downmix::new(channels, mask).mix((0..channels).map(|c| if c == channel { 0.5 } else { 0.0 }))
    }

    #[test]
    fn every_speaker_lands_on_its_side() {
        let h = 0.5 * HALF_POWER;
        // 5.1 with side and with back speakers, and unknown layout: L R C LFE Ls Rs.
        for mask in [0x60F, 0x03F, 0] {
            let got: Vec<Stereo> = (0..6).map(|c| solo(6, mask, c)).collect();
            assert_eq!(got, [[0.5, 0.0], [0.0, 0.5], [h, h], [0.0, 0.0], [h, 0.0], [0.0, h]]);
        }
        // 7.1: back and side pairs behind the first four.
        let got: Vec<Stereo> = (4..8).map(|c| solo(8, 0x63F, c)).collect();
        assert_eq!(got, [[h, 0.0], [0.0, h], [h, 0.0], [0.0, h]]);
        // Quad has no centre: the third channel is back left.
        assert_eq!(solo(4, 0x033, 2), [h, 0.0]);
        // 3.0 and 2.1 only differ in the mask.
        assert_eq!((solo(3, 0x007, 2), solo(3, 0x00B, 2)), ([h, h], [0.0, 0.0]));
        // 7.1.4: top front left and top back right.
        assert_eq!((solo(12, 0x2D63F, 8), solo(12, 0x2D63F, 11)), ([h, 0.0], [0.0, h]));
    }

    #[test]
    fn mono_and_stereo_are_untouched() {
        assert_eq!(Downmix::new(1, 0x4).mix([0.3].into_iter()), [0.3, 0.3]);
        assert_eq!(Downmix::new(2, 0x3).mix([1.2, -0.7].into_iter()), [1.2, -0.7]);
        assert_eq!(Downmix::new(7, 0).mix((1..=7).map(|v| v as f32 / 10.0)), [0.1, 0.2]);
    }

    #[test]
    fn loud_passages_are_limited_and_the_volume_returns() {
        let mut mix = Downmix::new(6, 0x60F);
        let quiet = |mix: &mut Downmix| mix.mix([0.5, 0.5, 0.0, 0.0, 0.0, 0.0].into_iter())[0];
        assert_eq!(quiet(&mut mix), 0.5);
        for i in 0..4800 {
            let v = (i as f32 * 0.1).sin();
            let out = mix.mix([v; 6].into_iter());
            assert!(out[0].abs() <= 1.0001 && out[1].abs() <= 1.0001);
        }
        assert!(quiet(&mut mix) < 0.25);
        for _ in 0..48_000 {
            quiet(&mut mix);
        }
        assert!(quiet(&mut mix) > 0.49);
    }
}

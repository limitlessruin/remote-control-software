//! Sample rate conversion between audio devices and the 48 kHz stream.

pub type Stereo = [f32; 2];

/// Input samples that contribute to one output sample when the rate goes up.
const TAPS: usize = 64;
/// Kaiser window shape: about 80 dB of attenuation.
const BETA: f64 = 8.0;
/// Middle of the filter slope, relative to half of the lower rate.
const CUTOFF: f64 = 0.96;

/// Streaming windowed-sinc resampler. Input may arrive in pieces of any size.
pub struct Resampler {
    /// Output samples lie `step / phases` input samples apart.
    step: usize,
    phases: usize,
    taps: usize,
    filter: Vec<f32>, // `taps` coefficients for each phase
    input: Vec<Stereo>,
    phase: usize,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let (from, to) = (from.max(1) as usize, to.max(1) as usize);
        let common = gcd(from, to);
        let (step, phases) = (from / common, to / common);
        let taps = if from == to { 1 } else { TAPS * from.div_ceil(to) };
        let cutoff = CUTOFF * (to as f64 / from as f64).min(1.0);
        let half = taps as f64 / 2.0;
        let mut filter = Vec::with_capacity(phases * taps);
        for phase in 0..phases {
            let centre = half - 1.0 + phase as f64 / phases as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    let x = i as f64 - centre;
                    sinc(cutoff * x) * bessel(BETA * (1.0 - (x / half).powi(2)).max(0.0).sqrt())
                })
                .collect();
            let sum: f64 = row.iter().sum();
            filter.extend(row.iter().map(|c| (c / sum) as f32));
        }
        if from == to {
            filter = vec![1.0];
        }
        Self { step, phases, taps, filter, input: vec![[0.0; 2]; taps - 1], phase: 0 }
    }

    /// Converts `input` and appends the result to `out`.
    pub fn process(&mut self, input: impl IntoIterator<Item = Stereo>, out: &mut impl Extend<Stereo>) {
        self.input.extend(input);
        let mut at = 0;
        while at + self.taps <= self.input.len() {
            let row = &self.filter[self.phase * self.taps..][..self.taps];
            let mut sum = [0.0; 2];
            for (c, s) in row.iter().zip(&self.input[at..]) {
                sum[0] += c * s[0];
                sum[1] += c * s[1];
            }
            out.extend([sum]);
            self.phase += self.step;
            at += self.phase / self.phases;
            self.phase %= self.phases;
        }
        // The filter is longer than a step, so this never goes past the end.
        self.input.drain(..at);
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

fn sinc(x: f64) -> f64 {
    let x = x * std::f64::consts::PI;
    if x.abs() < 1e-9 {
        1.0
    } else {
        x.sin() / x
    }
}

/// Modified Bessel function of the first kind, order zero.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

pub fn to_i16(sample: f32) -> i16 {
    (sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

pub fn from_i16(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone(rate: u32, hz: f64, seconds: f64) -> Vec<Stereo> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|i| {
                let v = (i as f64 / f64::from(rate) * hz * TAU).sin() as f32 * 0.5;
                [v, -v]
            })
            .collect()
    }

    /// Converts in uneven pieces, as devices deliver them.
    fn convert(from: u32, to: u32, input: &[Stereo]) -> Vec<Stereo> {
        let (mut r, mut out) = (Resampler::new(from, to), Vec::new());
        let (mut rest, mut n) = (input, 1);
        while !rest.is_empty() {
            let (piece, later) = rest.split_at(n.min(rest.len()));
            r.process(piece.iter().copied(), &mut out);
            rest = later;
            n = n * 7 % 997 + 1;
        }
        out
    }

    /// Level of the best fitting sine and of everything else, in dB relative to the input tone.
    fn analyse(out: &[Stereo], rate: u32, hz: f64) -> (f64, f64) {
        // Skip the start and use whole periods of 1/10 s so that sine and cosine are orthogonal.
        let n = rate as usize / 10 * 5;
        let out = &out[rate as usize / 10..][..n];
        let angle = |i: usize| i as f64 / f64::from(rate) * hz * TAU;
        let (mut s, mut c) = (0.0, 0.0);
        for (i, v) in out.iter().enumerate() {
            assert_eq!(v[0], -v[1]);
            s += f64::from(v[0]) * angle(i).sin() * 2.0 / n as f64;
            c += f64::from(v[0]) * angle(i).cos() * 2.0 / n as f64;
        }
        let noise: f64 = out
            .iter()
            .enumerate()
            .map(|(i, v)| (f64::from(v[0]) - s * angle(i).sin() - c * angle(i).cos()).powi(2))
            .sum::<f64>()
            / n as f64;
        (10.0 * ((s * s + c * c) / 0.25).log10(), 10.0 * (noise / 0.125).max(1e-20).log10())
    }

    #[test]
    fn tones_keep_pitch_level_and_purity() {
        for (from, to) in [(44_100, 48_000), (96_000, 48_000), (192_000, 48_000), (88_200, 48_000), (32_000, 48_000), (16_000, 48_000), (48_000, 44_100), (48_000, 96_000), (48_000, 192_000)] {
            let highest = f64::from(from.min(to)) * 0.42;
            for hz in [100.0, 1_000.0, (highest / 10.0).floor() * 10.0] {
                let out = convert(from, to, &tone(from, hz, 0.8));
                let (level, noise) = analyse(&out, to, hz);
                println!("{from} -> {to}, {hz} Hz: level {level:.2} dB, noise {noise:.0} dB");
                assert!(level.abs() < 0.1 && noise < -75.0);
            }
        }
    }

    #[test]
    fn frequencies_above_the_new_limit_do_not_fold_back() {
        for hz in [26_500.0, 30_000.0, 40_000.0] {
            let out = convert(96_000, 48_000, &tone(96_000, hz, 0.5));
            let rms = (out[2000..].iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / (out.len() - 2000) as f64).sqrt();
            let db = 20.0 * (rms / 0.5f64.powf(1.5)).log10();
            println!("{hz} Hz at 96000 -> 48000: {db:.0} dB");
            assert!(db < -70.0);
        }
    }

    #[test]
    fn length_never_drifts() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (192_000, 48_000), (11_025, 48_000)] {
            let out = convert(from, to, &vec![[0.1; 2]; from as usize * 20]);
            assert!(out.len().abs_diff(to as usize * 20) <= 1, "{from} -> {to}: {}", out.len());
        }
    }

    #[test]
    fn equal_rates_pass_through() {
        let input = tone(48_000, 440.0, 0.1);
        assert_eq!(convert(48_000, 48_000, &input), input);
        for v in [i16::MIN, -1, 0, 1, i16::MAX] {
            assert_eq!(to_i16(from_i16(v)), v);
        }
        assert_eq!((to_i16(1.5), to_i16(-1.5)), (i16::MAX, i16::MIN));
    }
}

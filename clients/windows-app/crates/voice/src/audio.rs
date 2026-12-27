//! The sound arithmetic of push to talk: any sample rate to 24 kHz, fixed-size
//! chunks and the loudness meter. Pure, so it is tested without a microphone.

use std::f64::consts::PI;

pub const OUTPUT_RATE: u32 = 24_000;
/// 50 ms at 24 kHz.
pub const CHUNK_SAMPLES: usize = 1_200;

/// Converts mono samples to 24 kHz with a low-pass filter. Leaving samples out
/// instead would fold everything above 12 kHz back into the speech as noise.
///
/// The filter is a Kaiser-windowed sinc, tabulated for each of the positions
/// an output sample can have between two input samples. Its delay is taken
/// out, so output sample n is the sound at n / 24000 seconds.
pub struct Resampler {
    /// `phases` rows of `taps` weights.
    table: Vec<f32>,
    taps: usize,
    /// Output/input rate as a reduced fraction: phases / step.
    phases: usize,
    step: usize,
    phase: usize,
    /// First sample of the next filter window, in `pending`.
    pos: usize,
    pending: Vec<f32>,
}

impl Resampler {
    pub fn new(input_rate: u32) -> Resampler {
        let input_rate = input_rate.max(1);
        let common = gcd(input_rate, OUTPUT_RATE);
        let (phases, step) = ((OUTPUT_RATE / common) as usize, (input_rate / common) as usize);
        if phases == step {
            return Resampler {
                table: vec![1.0],
                taps: 1,
                phases,
                step,
                phase: 0,
                pos: 0,
                pending: Vec::new(),
            };
        }
        // Everything from the lower of the two half-rates up is removed (80 dB
        // down); the slope of the filter takes the last eighth below it.
        const ATTENUATION: f64 = 80.0;
        let limit = f64::from(input_rate.min(OUTPUT_RATE)) / 2.0;
        let slope = limit / 8.0;
        let cutoff = (limit - slope / 2.0) / f64::from(input_rate);
        let width = (ATTENUATION - 8.0) / (2.285 * 2.0 * PI * slope / f64::from(input_rate));
        let half = (width / 2.0).ceil() as usize + 1;
        let taps = 2 * half;
        let beta = 0.1102 * (ATTENUATION - 8.7);

        let mut table = Vec::with_capacity(phases * taps);
        for phase in 0..phases {
            let offset = phase as f64 / phases as f64;
            let row: Vec<f64> = (0..taps)
                .map(|k| {
                    let t = k as f64 - (half - 1) as f64 - offset;
                    let edge = t / half as f64;
                    let window = bessel_i0(beta * (1.0 - edge * edge).max(0.0).sqrt());
                    let x = 2.0 * PI * cutoff * t;
                    window * if x.abs() < 1e-9 { 1.0 } else { x.sin() / x }
                })
                .collect();
            // Each row sums to one, so the level is the same at every position.
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|w| (w / sum) as f32));
        }
        // Silence before the first sample, so the filter can start on it.
        Resampler {
            table,
            taps,
            phases,
            step,
            phase: 0,
            pos: 0,
            pending: vec![0.0; half - 1],
        }
    }

    /// Appends to `out` what can be computed so far; the rest waits for more input.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.pending.extend_from_slice(input);
        while self.pos + self.taps <= self.pending.len() {
            let window = &self.pending[self.pos..self.pos + self.taps];
            let row = &self.table[self.phase * self.taps..][..self.taps];
            out.push(window.iter().zip(row).map(|(s, w)| s * w).sum());
            self.phase += self.step;
            self.pos += self.phase / self.phases;
            self.phase %= self.phases;
        }
        let used = self.pos.min(self.pending.len());
        self.pending.drain(..used);
        self.pos -= used;
    }

    /// The last samples, which were waiting for input that will not come.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let silence = vec![0.0; self.taps / 2];
        self.push(&silence, out);
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The modified Bessel function the Kaiser window is made of, as its power series.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut n) = (1.0, 1.0, 1.0);
    while term > sum * 1e-12 {
        term *= (x / (2.0 * n)).powi(2);
        sum += term;
        n += 1.0;
    }
    sum
}

pub fn to_pcm16(sample: f32) -> i16 {
    // `as` keeps the result in range and turns "not a number" into silence.
    (sample * 32_768.0).round() as i16
}

/// Cuts samples into chunks of `CHUNK_SAMPLES`.
#[derive(Default)]
pub struct Chunker {
    pending: Vec<i16>,
}

impl Chunker {
    pub fn push(&mut self, samples: impl IntoIterator<Item = i16>, mut full: impl FnMut(&[i16])) {
        self.pending.extend(samples);
        let mut chunks = self.pending.chunks_exact(CHUNK_SAMPLES);
        for chunk in &mut chunks {
            full(chunk);
        }
        let rest = chunks.remainder().len();
        self.pending.drain(..self.pending.len() - rest);
    }

    /// The last chunk, shorter than the others; empty when nothing is left.
    pub fn flush(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.pending)
    }
}

pub fn little_endian(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Loudness in 0..1: -50 dB to full scale, as on the Mac.
pub fn level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (f64::from(s) / 32_768.0).powi(2)).sum();
    let rms = (sum / samples.len() as f64).sqrt();
    // Silence has a level of minus infinity, which clamps to 0.
    ((20.0 * rms.log10() + 50.0) / 50.0).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn tone(rate: u32, hz: f64, amplitude: f64, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|n| (amplitude * (2.0 * PI * hz * n as f64 / f64::from(rate)).sin()) as f32)
            .collect()
    }

    fn resample(rate: u32, input: &[f32], block: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(rate);
        let mut out = Vec::new();
        for part in input.chunks(block) {
            resampler.push(part, &mut out);
        }
        resampler.finish(&mut out);
        out
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    /// The middle, away from where the tone starts and stops.
    fn middle(samples: &[f32]) -> &[f32] {
        &samples[2_000..samples.len() - 2_000]
    }

    #[test]
    fn a_tone_keeps_its_pitch_level_and_timing() {
        for rate in [8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000, 192_000] {
            let out = resample(rate, &tone(rate, 1_000.0, 0.5, rate as usize), 441);
            assert_eq!(out.len(), 24_000, "one second stays one second at {rate}");
            // The difference from an ideal tone covers pitch, level and delay at once.
            let ideal = tone(24_000, 1_000.0, 0.5, 24_000);
            let error: Vec<f32> = out.iter().zip(&ideal).map(|(a, b)| a - b).collect();
            assert!(rms(middle(&error)) < 0.000_5, "{rate}: {}", rms(middle(&error)));
        }
    }

    #[test]
    fn speech_up_to_ten_kilohertz_passes() {
        for rate in [44_100, 48_000] {
            let out = resample(rate, &tone(rate, 10_000.0, 0.5, rate as usize), 480);
            assert!((rms(middle(&out)) / (0.5 / 2f64.sqrt()) - 1.0).abs() < 0.01, "{rate}");
        }
    }

    #[test]
    fn sound_above_twelve_kilohertz_is_removed_not_folded_back() {
        for (rate, hz) in [
            (44_100, 12_100.0),
            (44_100, 20_000.0),
            (48_000, 12_100.0),
            (48_000, 23_000.0),
        ] {
            let out = resample(rate, &tone(rate, hz, 0.5, rate as usize), 480);
            assert!(
                rms(middle(&out)) < 0.5 / 2f64.sqrt() / 1_000.0,
                "{hz} at {rate}: {}",
                rms(middle(&out))
            );
        }
    }

    #[test]
    fn the_size_of_the_packets_changes_nothing() {
        for rate in [16_000, 44_100, 48_000, 192_000] {
            let input = tone(rate, 440.0, 0.8, 9_999);
            let whole = resample(rate, &input, input.len());
            assert_eq!(whole.len(), (9_999 * 24_000usize).div_ceil(rate as usize));
            for block in [1, 7, 480] {
                assert_eq!(resample(rate, &input, block), whole, "{rate}, packets of {block}");
            }
        }
    }

    #[test]
    fn an_empty_recording_gives_nothing() {
        for rate in [24_000, 44_100, 48_000] {
            assert_eq!(resample(rate, &[], 1), Vec::<f32>::new());
        }
    }

    #[test]
    fn chunks_lose_and_repeat_nothing() {
        let input: Vec<i16> = (0..5_000).collect();
        let mut chunker = Chunker::default();
        let mut chunks: Vec<Vec<i16>> = Vec::new();
        for part in input.chunks(333) {
            chunker.push(part.iter().copied(), |c| chunks.push(c.to_vec()));
        }
        assert!(chunks.iter().all(|c| c.len() == CHUNK_SAMPLES));
        assert_eq!(chunks.len(), 4);
        chunks.push(chunker.flush());
        assert_eq!(chunks.concat(), input);
        assert!(chunker.flush().is_empty());
    }

    #[test]
    fn samples_are_little_endian_and_never_wrap_around() {
        assert_eq!(little_endian(&[1, -2]), [1, 0, 0xFE, 0xFF]);
        assert_eq!(to_pcm16(1.5), i16::MAX);
        assert_eq!(to_pcm16(-1.5), i16::MIN);
        assert_eq!(to_pcm16(f32::NAN), 0);
    }

    #[test]
    fn the_level_goes_from_silence_to_full_scale() {
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&[0; 100]), 0.0);
        assert_eq!(level(&[i16::MIN; 100]), 1.0);
        // A tenth of full scale is -20 dB.
        assert!((level(&[3_277; 100]) - 0.6).abs() < 0.001);
    }
}

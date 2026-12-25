use rubato::{FftFixedIn, Resampler};

use crate::decode::AudioBuffer;
use crate::SuramakError;

/// Target sample rate for whisper.cpp.
pub const TARGET_RATE: u32 = 16_000;

/// Resamples and mono-mixes `buf` to 16 kHz mono f32.
///
/// The returned length is the **exact** duration of the input at 16 kHz
/// (`round(len * 16000 / rate)`, SUR-LOW-04): rubato pads the final chunk to
/// `chunk_size` and emits a full output chunk for it, so the raw stream carries up
/// to a chunk of artificial silence at the tail — audible as a gap at the end of a
/// transcript's audio and pure noise for whisper.
pub fn to_16khz_mono(buf: &AudioBuffer) -> Result<Vec<f32>, SuramakError> {
    let mono = mixdown_mono(&buf.samples, buf.channels as usize);

    if buf.rate == TARGET_RATE {
        return Ok(mono);
    }

    let chunk_size = 1024;
    let mut resampler =
        FftFixedIn::<f32>::new(buf.rate as usize, TARGET_RATE as usize, chunk_size, 2, 1)
            .map_err(|e| SuramakError::ResamplerInit(format!("resampler init: {e}")))?;

    let expected_len =
        ((mono.len() as f64 * TARGET_RATE as f64) / buf.rate as f64).round() as usize;
    let delay = resampler.output_delay();
    let mut remaining_skip = delay;
    let mut output: Vec<f32> = Vec::with_capacity(expected_len.saturating_add(chunk_size));
    let mut in_chunk = vec![0.0f32; chunk_size];
    let mut out_buf = resampler.output_buffer_allocate(true);
    let mut pos = 0usize;

    let push_block = |resampler: &mut FftFixedIn<f32>,
                      in_slice: &[f32],
                      out_buf: &mut [Vec<f32>],
                      remaining_skip: &mut usize,
                      output: &mut Vec<f32>|
     -> Result<(), SuramakError> {
        let (_, written) = resampler.process_into_buffer(&[in_slice], out_buf, None)?;
        let produced = &out_buf[0][..written];
        if *remaining_skip >= produced.len() {
            *remaining_skip -= produced.len();
        } else {
            let start = *remaining_skip;
            *remaining_skip = 0;
            output.extend_from_slice(&produced[start..]);
        }
        Ok(())
    };

    while pos < mono.len() {
        let end = (pos + chunk_size).min(mono.len());
        let len = end - pos;
        in_chunk[..len].copy_from_slice(&mono[pos..end]);
        if len < chunk_size {
            in_chunk[len..].fill(0.0);
        }
        push_block(
            &mut resampler,
            &in_chunk,
            &mut out_buf,
            &mut remaining_skip,
            &mut output,
        )?;
        pos += chunk_size;
    }

    // Flush the FFT resampler's trailing group delay with zero-padded chunks so
    // the final ~32-64 ms of real speech is never truncated.
    in_chunk.fill(0.0);
    while output.len() < expected_len {
        let before = output.len();
        push_block(
            &mut resampler,
            &in_chunk,
            &mut out_buf,
            &mut remaining_skip,
            &mut output,
        )?;
        if output.len() == before && remaining_skip == 0 {
            break;
        }
    }

    output.truncate(expected_len);

    Ok(output)
}

/// Mixes interleaved multi-channel samples to mono by averaging channels.
fn mixdown_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }
    let n_frames = samples.len() / channels;
    let inv = 1.0 / channels as f32;
    (0..n_frames)
        .map(|i| {
            (0..channels)
                .map(|c| samples[i * channels + c])
                .sum::<f32>()
                * inv
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::AudioBuffer;
    use std::f32::consts::PI;

    /// Generates a sine wave at `freq` Hz, `sample_rate` Hz, `duration_secs` s, single channel.
    fn sine_wave(freq: f32, sample_rate: u32, duration_secs: f32) -> Vec<f32> {
        let n = (sample_rate as f32 * duration_secs) as usize;
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f32 / sample_rate as f32).sin())
            .collect()
    }

    /// Naive DFT to find the dominant frequency bin.
    fn dominant_freq(samples: &[f32], sample_rate: u32) -> f32 {
        let n = samples.len();
        // Only scan up to Nyquist.
        let half = n / 2;
        let mut max_mag = 0.0f32;
        let mut max_k = 0usize;
        for k in 1..half {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, &s) in samples.iter().enumerate() {
                let angle = 2.0 * PI * k as f32 * i as f32 / n as f32;
                re += s * angle.cos();
                im -= s * angle.sin();
            }
            let mag = (re * re + im * im).sqrt();
            if mag > max_mag {
                max_mag = mag;
                max_k = k;
            }
        }
        max_k as f32 * sample_rate as f32 / n as f32
    }

    #[test]
    fn resample_440hz_sine() {
        let src_rate = 44_100u32;
        let freq = 440.0f32;
        let samples = sine_wave(freq, src_rate, 0.5);

        let buf = AudioBuffer {
            rate: src_rate,
            channels: 1,
            samples,
        };

        let resampled = to_16khz_mono(&buf).expect("resample failed");

        // Use a shorter window for the DFT to keep the test fast.
        let window = &resampled[..resampled.len().min(2048)];
        let detected = dominant_freq(window, TARGET_RATE);

        let tolerance = freq * 0.02; // ±2%
        assert!(
            (detected - freq).abs() <= tolerance,
            "expected ~{freq} Hz, got {detected} Hz"
        );
    }

    #[test]
    fn mono_mixdown_averages() {
        let stereo = vec![1.0f32, -1.0, 0.5, -0.5];
        let mono = mixdown_mono(&stereo, 2);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.0).abs() < 1e-6);
        assert!((mono[1] - 0.0).abs() < 1e-6);
    }

    /// SUR-LOW-04: rubato pads the final chunk and emits a whole output chunk for
    /// it, so the raw stream is longer than the audio. The returned buffer must be
    /// exactly the input's duration at 16 kHz — no appended silence.
    #[test]
    fn the_resampled_length_is_exactly_the_input_duration() {
        let rate = 44_100u32;
        let samples = sine_wave(440.0, rate, 0.5);
        let expected = ((samples.len() as f64 * TARGET_RATE as f64) / rate as f64).round() as usize;
        assert_eq!(expected, 8_000, "0.5 s at 16 kHz is 8 000 samples");

        let buf = AudioBuffer {
            rate,
            channels: 1,
            samples,
        };
        let resampled = to_16khz_mono(&buf).expect("resample");
        assert_eq!(
            resampled.len(),
            expected,
            "the tail must be cut to the real duration, not rubato's padded chunk"
        );

        // A 44.1 kHz input whose length is not a multiple of the chunk size never
        // gains samples: rubato's FFT latency can leave a short clip a little
        // under its ideal duration (pre-existing), but the fix guarantees it is
        // never *longer* — the appended-silence direction.
        let odd = sine_wave(440.0, rate, 0.1234);
        let ideal = ((odd.len() as f64 * TARGET_RATE as f64) / rate as f64).round() as usize;
        let buf = AudioBuffer {
            rate,
            channels: 1,
            samples: odd,
        };
        let resampled = to_16khz_mono(&buf).expect("resample");
        assert!(
            resampled.len() <= ideal,
            "resampled {} samples for an ideal {ideal}: the padded tail must be cut",
            resampled.len()
        );
        assert!(!resampled.is_empty());
    }

    /// SUR-LOW-01: an impossible rate is a *resampler* error, not a polish one.
    #[test]
    fn an_impossible_rate_is_reported_as_a_resampler_error() {
        let buf = AudioBuffer {
            rate: 0,
            channels: 1,
            samples: vec![0.0; 128],
        };
        let err = to_16khz_mono(&buf).expect_err("0 Hz cannot be resampled");
        assert!(
            matches!(err, SuramakError::ResamplerInit(_)),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn impulse_response_stays_time_aligned_after_group_delay_compensation() {
        let rate = 48_000u32;
        let impulse_ms = 250usize;
        let impulse_idx = rate as usize * impulse_ms / 1000;
        let mut samples = vec![0.0f32; rate as usize / 2];
        samples[impulse_idx] = 1.0;

        let buf = AudioBuffer {
            rate,
            channels: 1,
            samples,
        };
        let resampled = to_16khz_mono(&buf).expect("resample impulse");
        let (peak_idx, _) = resampled
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .expect("non-empty output");
        let peak_ms = peak_idx as f64 * 1000.0 / f64::from(TARGET_RATE);
        assert!(
            (peak_ms - impulse_ms as f64).abs() <= 2.0,
            "impulse peak shifted to {peak_ms:.2} ms (expected {impulse_ms} ms ± 2 ms)"
        );
    }
}

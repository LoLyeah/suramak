//! Turning a stopped capture into files, away from the UI thread.
//!
//! [`CapturedAudio`] owns everything the capture produced. [`save`] mixes it,
//! writes the parts and (for "save for later") compresses them. A failed save
//! hands the audio back, so the user can free disk space or pick another folder
//! and try again; the samples are dropped only once a save succeeded or the user
//! discarded them.
//!
//! SEAM: `StreamingWav` writes one source while it records. The desktop
//! recorder keeps every source in memory, because gain, mute and drift are
//! settled in one mix at Stop; writing during capture needs a copy per source
//! and a way to recover them at the next start.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use suramak_asr::mix;
use suramak_core::decode::AudioBuffer;
use suramak_core::resample;
use suramak_core::store::PendingRecordingPart;

/// One stopped capture, before anything is on disk.
#[derive(Debug)]
pub struct CapturedAudio {
    pub title: String,
    pub buffers: Vec<AudioBuffer>,
    pub duration: Duration,
    /// Per source: label, gain, muted.
    pub sources: Vec<(String, f32, bool)>,
    pub plan: SavePlan,
}

/// What happens to the audio once it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePlan {
    pub dir: PathBuf,
    /// The recording waits in the library instead of being transcribed now.
    pub for_later: bool,
    /// Keep the audio after transcription.
    pub keep: bool,
    pub compress: bool,
}

/// The answer of a save worker: the parts, or the reason plus the audio back.
pub type SaveResult = Result<SavedAudio, (String, Box<CapturedAudio>)>;

#[derive(Debug)]
pub struct SavedAudio {
    pub title: String,
    pub plan: SavePlan,
    pub parts: Vec<PendingRecordingPart>,
}

/// Mixes and writes `audio`. Blocking: worker threads, or the bounded quit path.
pub fn save(audio: CapturedAudio) -> SaveResult {
    match write_parts(&audio) {
        Ok(parts) => Ok(SavedAudio {
            title: audio.title,
            plan: audio.plan,
            parts,
        }),
        Err(message) => Err((message, Box::new(audio))),
    }
}

/// Runs [`save`] on its own thread and calls `wake` when it is done.
pub fn spawn(
    audio: CapturedAudio,
    wake: impl FnOnce() + Send + 'static,
) -> mpsc::Receiver<SaveResult> {
    let (tx, rx) = mpsc::channel();
    // The audio travels through a slot so a refused spawn does not lose it.
    let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(audio)));
    let thread_slot = std::sync::Arc::clone(&slot);
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("suramak-recording-save".to_string())
        .spawn(move || {
            let audio = thread_slot.lock().ok().and_then(|mut slot| slot.take());
            if let Some(audio) = audio {
                let _ = thread_tx.send(save(audio));
            }
            wake();
        });
    if spawned.is_err() {
        // No thread to spare: a short freeze beats a lost recording.
        if let Some(audio) = slot.lock().ok().and_then(|mut slot| slot.take()) {
            let _ = tx.send(save(audio));
        }
    }
    rx
}

fn write_parts(audio: &CapturedAudio) -> Result<Vec<PendingRecordingPart>, String> {
    let tracks: Vec<mix::MixTrack<'_>> = audio
        .buffers
        .iter()
        .zip(&audio.sources)
        .map(|(buffer, (label, gain, muted))| mix::MixTrack {
            label: label.clone(),
            rate: buffer.rate,
            samples: &buffer.samples,
            gain: *gain,
            muted: *muted,
        })
        .collect();
    let outcome = mix::mix(&tracks, Some(audio.duration))
        .map_err(|err| format!("could not mix the recording: {err}"))?;
    for report in &outcome.reports {
        tracing::info!(
            source = %report.label,
            rate = report.rate,
            samples = report.captured_samples,
            seconds = report.captured_seconds,
            drift_ppm = report.drift_ppm,
            gain = report.applied_gain,
            muted = report.muted,
            clamped = report.clamped,
            "capture source mixed"
        );
    }
    if outcome.clipped_samples > 0 {
        tracing::warn!(
            clipped_samples = outcome.clipped_samples,
            peak = outcome.peak,
            "the mix exceeded full scale and saturated at the PCM boundary"
        );
    }
    std::fs::create_dir_all(&audio.plan.dir)
        .map_err(|err| format!("could not open {}: {err}", audio.plan.dir.display()))?;
    let split = suramak_core::session::write_split_wavs(
        &outcome.samples,
        resample::TARGET_RATE,
        suramak_core::session::session_cap_ms(),
        &audio.plan.dir,
        &crate::app::recording_file_stem(&audio.title),
    )
    .map_err(|err| format!("could not write the recording: {err}"))?;
    if !split.plan.is_single() {
        tracing::info!(
            parts = split.parts.len(),
            summary = %split.plan.summary(),
            "the recording passed the session cap — split at pauses"
        );
    }
    let part_count = split.parts.len() as u32;
    Ok(split
        .parts
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let duration_ms = part.span.duration_ms(resample::TARGET_RATE);
            let (path, bytes) = if audio.plan.compress {
                compressed(&part.path)
            } else {
                let bytes = std::fs::metadata(&part.path).map_or(0, |meta| meta.len());
                (part.path, bytes)
            };
            PendingRecordingPart {
                path,
                duration_ms,
                bytes,
                part_index: index as u32 + 1,
                part_count,
            }
        })
        .collect())
}

/// Compresses a WAV, or keeps it when the encoder refuses.
fn compressed(wav: &Path) -> (PathBuf, u64) {
    match suramak_core::opus_encode::compress_wav_to_opus(wav) {
        Ok(done) => done,
        Err(err) => {
            tracing::warn!(
                "could not compress saved recording {}: {err}; keeping WAV",
                wav.display()
            );
            let bytes = std::fs::metadata(wav).map_or(0, |meta| meta.len());
            (wav.to_path_buf(), bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captured(dir: PathBuf) -> CapturedAudio {
        CapturedAudio {
            title: "Standup".to_string(),
            buffers: vec![AudioBuffer {
                rate: 16_000,
                channels: 1,
                samples: vec![0.1; 16_000],
            }],
            duration: Duration::from_secs(1),
            sources: vec![("Mic".to_string(), 1.0, false)],
            plan: SavePlan {
                dir,
                for_later: false,
                keep: true,
                compress: false,
            },
        }
    }

    #[test]
    fn a_failed_save_returns_the_audio_and_a_retry_elsewhere_writes_it() {
        let root = std::env::temp_dir().join(format!("suramak-save-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("temp dir");
        // A file where the folder should be: the write cannot succeed.
        let blocked = root.join("blocked");
        std::fs::write(&blocked, b"x").expect("blocker");

        let (message, mut audio) = save(captured(blocked)).expect_err("the folder is a file");
        assert!(message.contains("could not"), "{message}");
        assert_eq!(audio.buffers[0].samples.len(), 16_000, "no sample is lost");

        audio.plan.dir = root.join("elsewhere");
        let saved = save(*audio).expect("the retry succeeds");
        assert_eq!(saved.parts.len(), 1);
        assert_eq!(saved.parts[0].duration_ms, 1_000);
        assert!(saved.parts[0].path.is_file());
        let _ = std::fs::remove_dir_all(root);
    }
}

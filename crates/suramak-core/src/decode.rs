use rubato::{FftFixedIn, Resampler};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::sync::LazyLock;
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{CodecRegistry, CodecType, Decoder, DecoderOptions};
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia_adapter_libopus::OpusDecoder;

use crate::pcm::{self, PcmSlice};
use crate::resample::TARGET_RATE;
use crate::SuramakError;

/// Decoded audio ready for resampling.
#[derive(Debug)]
pub struct AudioBuffer {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

/// Display name + conversion hint carried into the actionable decode errors.
///
/// The user sees the file name (not the full path) and an `ffmpeg` command that
/// produces a file this build can decode.
struct InputLabel {
    name: String,
    suggested: String,
}

impl InputLabel {
    fn new(name: &str) -> Self {
        let suggested = std::path::Path::new(name)
            .with_extension("mp4")
            .to_string_lossy()
            .into_owned();
        Self {
            name: name.to_string(),
            suggested,
        }
    }

    /// The file name of `path` (falling back to the full path for odd inputs).
    fn from_path(path: &std::path::Path) -> Self {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("input");
        Self::new(name)
    }

    /// The probe found no reader for this container (or the file ran out of
    /// bytes before a format could be recognized).
    fn unsupported_format(&self, detail: &str) -> SuramakError {
        SuramakError::UnsupportedFormat {
            name: self.name.clone(),
            detail: detail.to_string(),
            suggested: self.suggested.clone(),
        }
    }

    /// The container demuxed, but no decoder exists for its audio codec.
    fn unsupported_codec(&self, codec: CodecType) -> SuramakError {
        let detail = match codec_name(codec) {
            Some(codec) => format!("the audio codec ({codec}) is not supported"),
            None => "the audio codec is not supported".to_string(),
        };
        SuramakError::UnsupportedFormat {
            name: self.name.clone(),
            detail,
            suggested: self.suggested.clone(),
        }
    }
}

/// Human name for a codec that demuxes but has no decoder in this build
/// (ALAC in an m4a is the case users actually hit; Opus decodes natively since
/// M10C, so it no longer reaches this map in the default build — kept because
/// this is a name table, not a support list).
fn codec_name(codec: CodecType) -> Option<&'static str> {
    use symphonia::core::codecs as c;
    Some(match codec {
        c::CODEC_TYPE_OPUS => "Opus",
        c::CODEC_TYPE_ALAC => "ALAC",
        c::CODEC_TYPE_WMA => "WMA",
        c::CODEC_TYPE_SPEEX => "Speex",
        c::CODEC_TYPE_EAC3 => "E-AC-3",
        c::CODEC_TYPE_AC4 => "AC-4",
        c::CODEC_TYPE_DCA => "DTS",
        _ => return None,
    })
}

/// The decode path's codec registry: symphonia's default set plus the libopus
/// adapter's Opus decoder (M10C).
///
/// symphonia 0.5 has no first-party Opus decoder, so webm/opus, mkv-opus and
/// raw Ogg-Opus (`.opus` voice notes) used to demux and then fail with the
/// conversion recipe. `OpusDecoder` registers for `CODEC_TYPE_OPUS`; the
/// adapter bundles libopus (compiled from source via `cc` — no runtime
/// library, nothing shipped separately). Built once per process; the registry
/// is read-only afterwards.
fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: LazyLock<CodecRegistry> = LazyLock::new(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_all::<OpusDecoder>();
        registry
    });
    &REGISTRY
}

/// Decodes audio from a file path into interleaved f32 samples.
///
/// Container support (M5): wav, mp3, flac, ogg/vorbis, m4a, mp4, mov, m4v and
/// mkv — a video file's first audio track is decoded and its video streams are
/// ignored. Opus decodes natively since M10C (webm, mkv, raw Ogg-Opus `.opus`
/// voice notes). Anything else fails with [`SuramakError::UnsupportedFormat`],
/// whose message names a working conversion.
///
/// **Shared-decode contract (M15.2):** this function — symphonia + the bundled
/// libopus adapter, plus the `Truncated` check — is *the* import decoder. The
/// Android M13-C import path must call it (or [`decode_file_cancellable`]) on
/// the copied local file, never a platform `MediaCodec`/`JNI` decoder, so the
/// same four container families and the same errors behave identically on
/// desktop and device.
pub fn decode_file(path: &std::path::Path) -> Result<AudioBuffer, SuramakError> {
    decode_file_cancellable(path, &|| false)
}

/// [`decode_file`] with a cooperative cancellation check.
///
/// `cancelled` is consulted before the probe and once per demuxed packet; the
/// first `true` returns [`SuramakError::Cancelled`] and drops every sample
/// collected so far — no partial buffer ever escapes. This is the same
/// cooperative shape as the ASR pipeline's stage checks: pass
/// `|| token.is_cancelled()` and the decode stops mid-file instead of after it.
pub fn decode_file_cancellable(
    path: &std::path::Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<AudioBuffer, SuramakError> {
    let label = InputLabel::from_path(path);
    let mut file = std::fs::File::open(path)?;
    // Structural truncation, before the demuxers touch the bytes:
    // - Ogg-Opus (the WhatsApp/Discord voice-note shape) hides its total length
    //   from a cut file; the tail page's EOS flag is the only signal.
    // - Matroska/WebM declares its Segment size up front, which a cut file
    //   cannot satisfy (and symphonia's EBML reader panics trying).
    if let Some(detail) = file_truncation_detail(&mut file)? {
        return Err(SuramakError::Truncated {
            name: label.name.clone(),
            detail,
        });
    }
    file.seek(SeekFrom::Start(0))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_stream(mss, hint, &label, cancelled)
}

/// Decodes audio from raw bytes (useful for tests).
pub fn decode_bytes(
    data: Vec<u8>,
    extension_hint: Option<&str>,
) -> Result<AudioBuffer, SuramakError> {
    decode_bytes_cancellable(data, extension_hint, &|| false)
}

/// [`decode_bytes`] with a cooperative cancellation check.
pub fn decode_bytes_cancellable(
    data: Vec<u8>,
    extension_hint: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> Result<AudioBuffer, SuramakError> {
    let label = InputLabel::new(&match extension_hint {
        Some(ext) => format!("input.{ext}"),
        None => "input".to_string(),
    });
    if let Some(detail) = bytes_truncation_detail(&data) {
        return Err(SuramakError::Truncated {
            name: label.name.clone(),
            detail,
        });
    }
    let cursor = Cursor::new(data);
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }
    decode_stream(mss, hint, &label, cancelled)
}

fn decode_stream(
    mss: MediaSourceStream,
    hint: Hint,
    label: &InputLabel,
    cancelled: &dyn Fn() -> bool,
) -> Result<AudioBuffer, SuramakError> {
    // The probe and the demuxer are foreign code. A malformed container can
    // panic in either (symphonia-format-mkv's EBML reader panics on a truncated
    // header); the boundary turns that into a named error instead of a crash.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_stream_inner(mss, hint, label, cancelled)
    }));
    match outcome {
        Ok(result) => result,
        Err(payload) => Err(SuramakError::DecoderPanic {
            name: label.name.clone(),
            detail: panic_detail(payload.as_ref()),
        }),
    }
}

/// The container + first audio track, opened once and driven packet by packet.
struct DecoderSetup {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    rate: u32,
    channels: u16,
    declared_frames: Option<u64>,
    /// True when `declared_frames` is an estimate (e.g., CBR/VBR MP3 without an
    /// exact Xing/Info frame count) rather than a container-exact sample count.
    duration_is_estimated: bool,
}

/// Maximum consecutive corrupt audio packets skipped before aborting decode.
const MAX_CONSECUTIVE_DECODE_ERRORS: usize = 32;

fn open_decoder(
    mss: MediaSourceStream,
    hint: Hint,
    label: &InputLabel,
) -> Result<DecoderSetup, SuramakError> {
    let format_opts = FormatOptions::default();
    let meta_opts = MetadataOptions::default();
    let dec_opts = DecoderOptions::default();

    let probed = match symphonia::default::get_probe().format(&hint, mss, &format_opts, &meta_opts)
    {
        Ok(probed) => probed,
        // No reader for this container — a user-facing, actionable error.
        Err(symphonia::core::errors::Error::Unsupported(_)) => {
            return Err(label.unsupported_format("this file's format is not supported"));
        }
        // A marker scan (or a matched reader's header scan) that ran off the end
        // of the file — e.g. a real `.aiff`, which this build has no reader for.
        Err(symphonia::core::errors::Error::IoError(e))
            if e.kind() == std::io::ErrorKind::UnexpectedEof =>
        {
            return Err(label
                .unsupported_format("this file's format is not supported (empty or truncated)"));
        }
        Err(err) => return Err(SuramakError::Symphonia(err)),
    };
    let format = probed.format;

    // The first track with a real codec: for video files this skips the video
    // streams (demuxers map them to `CODEC_TYPE_NULL`) and picks the audio track.
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or(SuramakError::NoAudioData)?;

    let track_id = track.id;
    let decoder = match codec_registry().make(&track.codec_params, &dec_opts) {
        Ok(decoder) => decoder,
        // The container demuxed, but there is no decoder for its audio codec
        // (e.g. ALAC in an m4a; Opus decoded natively since M10C) —
        // actionable, same as the probe case.
        Err(symphonia::core::errors::Error::Unsupported(_)) => {
            return Err(label.unsupported_codec(track.codec_params.codec));
        }
        Err(err) => return Err(SuramakError::Symphonia(err)),
    };

    let rate = track.codec_params.sample_rate.unwrap_or(44100);
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(1);
    let declared_frames = track.codec_params.n_frames;
    let duration_is_estimated = matches!(
        track.codec_params.codec,
        symphonia::core::codecs::CODEC_TYPE_MP1
            | symphonia::core::codecs::CODEC_TYPE_MP2
            | symphonia::core::codecs::CODEC_TYPE_MP3
    );

    Ok(DecoderSetup {
        format,
        decoder,
        track_id,
        rate,
        channels,
        declared_frames,
        duration_is_estimated,
    })
}

fn decode_stream_inner(
    mss: MediaSourceStream,
    hint: Hint,
    label: &InputLabel,
    cancelled: &dyn Fn() -> bool,
) -> Result<AudioBuffer, SuramakError> {
    if cancelled() {
        return Err(SuramakError::Cancelled);
    }
    let mut setup = open_decoder(mss, hint, label)?;
    let declared_frames = setup.declared_frames;
    let duration_is_estimated = setup.duration_is_estimated;

    let mut samples: Vec<f32> = Vec::new();
    let mut frames_decoded = 0u64;
    let mut observed_spec: Option<(u32, u16)> = None;

    // Third-party demuxers can panic on malformed input (symphonia-format-mkv's
    // EBML reader does on a truncated Matroska cluster). The packet loop runs
    // behind `catch_unwind`: a panic becomes a named error, never a process
    // abort. Panics from our own code are caught too — the alternative is a
    // crashed import for a file the user just shared.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_packets(&mut setup, &mut frames_decoded, cancelled, &mut |chunk| {
            match chunk {
                PacketChunk::Audio(buf) => {
                    let spec = buf.spec();
                    let ch = spec.channels.count() as u16;
                    if ch == 0 {
                        return Ok(());
                    }
                    if observed_spec.is_none() {
                        observed_spec = Some((spec.rate.max(1), ch));
                    }
                    append_samples(&mut samples, buf);
                }
                PacketChunk::Silence { frames, channels } => {
                    let count = frames.saturating_mul(usize::from(channels.max(1)));
                    samples.resize(samples.len().saturating_add(count), 0.0);
                }
            }
            Ok(())
        })
    }));
    let (rate, channels) = observed_spec.unwrap_or((setup.rate, setup.channels));
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(err),
        Err(payload) => {
            // If the container declared a length and the panic happened with
            // most of it missing, "truncated" is the honest diagnosis; the
            // panic is just how this demuxer reports the missing bytes.
            if let Some(err) = truncation_error(
                label,
                declared_frames,
                frames_decoded,
                rate,
                duration_is_estimated,
            ) {
                return Err(err);
            }
            return Err(SuramakError::DecoderPanic {
                name: label.name.clone(),
                detail: panic_detail(payload.as_ref()),
            });
        }
    }

    if samples.is_empty() {
        return Err(SuramakError::NoAudioData);
    }

    // Truncation: a declared length minus a 100 ms codec-delay/padding tolerance
    // is the floor a complete file must reach. Short files fail with a named,
    // actionable error instead of silently importing half a voice note.
    if let Some(err) = truncation_error(
        label,
        declared_frames,
        frames_decoded,
        rate,
        duration_is_estimated,
    ) {
        return Err(err);
    }

    Ok(AudioBuffer {
        rate,
        channels,
        samples,
    })
}

enum PacketChunk<'a> {
    Audio(&'a AudioBufferRef<'a>),
    Silence { frames: usize, channels: u16 },
}

/// The packet loop, factored out so callers can wrap it in `catch_unwind` (the
/// decoder is foreign code) and choose where decoded frames go: the in-memory
/// [`AudioBuffer`] or the streaming 16 kHz writer.
///
/// Bounded corrupt packets (`Error::DecodeError`, up to
/// [`MAX_CONSECUTIVE_DECODE_ERRORS`] in a row) are skipped with equivalent
/// silence insertion so a single damaged MP3/AAC frame never aborts a long file.
fn run_packets(
    setup: &mut DecoderSetup,
    frames_decoded: &mut u64,
    cancelled: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(PacketChunk<'_>) -> Result<(), SuramakError>,
) -> Result<(), SuramakError> {
    let mut consecutive_decode_errors = 0usize;
    let mut total_skipped_packets = 0usize;
    let mut last_frame_size: usize = 0;
    let mut last_channels: u16 = setup.channels.max(1);

    loop {
        // Cooperative cancellation: one check per demuxed packet (M15.2).
        if cancelled() {
            return Err(SuramakError::Cancelled);
        }
        let packet = match setup.format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(symphonia::core::errors::Error::ResetRequired) => {
                setup.decoder.reset();
                continue;
            }
            Err(e) => return Err(SuramakError::Symphonia(e)),
        };

        if packet.track_id() != setup.track_id {
            continue;
        }

        let decoded = match setup.decoder.decode(&packet) {
            Ok(buf) => {
                consecutive_decode_errors = 0;
                buf
            }
            Err(symphonia::core::errors::Error::DecodeError(reason)) => {
                consecutive_decode_errors += 1;
                total_skipped_packets += 1;
                if consecutive_decode_errors > MAX_CONSECUTIVE_DECODE_ERRORS {
                    return Err(SuramakError::Symphonia(
                        symphonia::core::errors::Error::DecodeError(reason),
                    ));
                }
                let silence_frames = if packet.dur() > 0 {
                    usize::try_from(packet.dur()).unwrap_or(last_frame_size)
                } else {
                    last_frame_size
                };
                if silence_frames > 0 {
                    *frames_decoded += silence_frames as u64;
                    sink(PacketChunk::Silence {
                        frames: silence_frames,
                        channels: last_channels,
                    })?;
                }
                tracing::warn!(
                    skipped = total_skipped_packets,
                    consecutive = consecutive_decode_errors,
                    reason,
                    "skipping corrupt audio packet with silence placeholder"
                );
                continue;
            }
            Err(err) => return Err(SuramakError::Symphonia(err)),
        };

        let ch = decoded.spec().channels.count() as u16;
        if ch == 0 {
            continue;
        }
        last_channels = ch;
        let frames = decoded.frames();
        if frames > 0 {
            last_frame_size = frames;
        }
        *frames_decoded += frames as u64;
        sink(PacketChunk::Audio(&decoded))?;
    }
    if total_skipped_packets > 0 {
        tracing::warn!(
            total_skipped_packets,
            "completed audio decode after skipping corrupt packet(s)"
        );
    }
    Ok(())
}

/// The named truncation error when fewer frames than the container declared were
/// decoded (100 ms tolerance for codec delay/padding), else `None`.
///
/// For estimated-duration formats (CBR/VBR MP3 without an exact Xing/Info sample
/// count), a clean EOF is accepted as complete even when Symphonia's byte-rate
/// estimate drifts from the decoded frame count (avoiding false truncation on
/// valid 60/90-minute CBR MP3s), logging a warning on large discrepancies.
fn truncation_error(
    label: &InputLabel,
    declared_frames: Option<u64>,
    frames_decoded: u64,
    rate: u32,
    duration_is_estimated: bool,
) -> Option<SuramakError> {
    let expected = declared_frames.filter(|frames| *frames > 0)?;
    let rate = rate.max(1);
    let tolerance = u64::from(rate) / 10;
    if frames_decoded.saturating_add(tolerance) >= expected {
        return None;
    }
    let got_s = frames_decoded as f64 / f64::from(rate);
    let want_s = expected as f64 / f64::from(rate);
    if duration_is_estimated {
        tracing::warn!(
            file = %label.name,
            decoded_s = got_s,
            estimated_s = want_s,
            "MP3 estimated duration differed from decoded frames; accepting clean EOF"
        );
        return None;
    }
    Some(SuramakError::Truncated {
        name: label.name.clone(),
        detail: format!("decoded {got_s:.2} s of a declared {want_s:.2} s"),
    })
}

/// A panic payload as text (most panics carry `&str` or `String`).
fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown decoder panic".to_string()
    }
}

/// Ogg capture pattern (`OggS`), the only container that hides its total length
/// from a truncated file.
const OGG_CAPTURE: &[u8] = b"OggS";
/// The last Ogg page is at most 65,307 bytes; 128 KiB of tail always contains it.
const OGG_TAIL_BYTES: u64 = 128 * 1024;

/// Structural truncation check for an on-disk file (see [`bytes_truncation_detail`]).
fn file_truncation_detail(file: &mut std::fs::File) -> std::io::Result<Option<String>> {
    let len = file.metadata()?.len();
    let mut head = [0u8; 512];
    let read = file.read(&mut head)?;
    let head = &head[..read];
    if head.starts_with(OGG_CAPTURE) {
        let tail_len = len.min(OGG_TAIL_BYTES) as usize;
        let mut tail = vec![0u8; tail_len];
        file.seek(SeekFrom::Start(len - tail_len as u64))?;
        file.read_exact(&mut tail)?;
        return Ok(ogg_tail_is_truncated(&tail)
            .then(|| "the Ogg stream ends before its end-of-stream page".to_string()));
    }
    Ok(mkv_truncation_detail(head, len))
}

/// The same check over in-memory bytes (the `decode_bytes` path).
fn bytes_truncation_detail(data: &[u8]) -> Option<String> {
    let len = data.len() as u64;
    if data.starts_with(OGG_CAPTURE) {
        let tail_start = data.len().saturating_sub(OGG_TAIL_BYTES as usize);
        return ogg_tail_is_truncated(&data[tail_start..])
            .then(|| "the Ogg stream ends before its end-of-stream page".to_string());
    }
    mkv_truncation_detail(&data[..data.len().min(512)], len)
}

/// Matroska/WebM structural completeness: the Segment element's declared size
/// must fit inside the file. `None` for a non-Matroska file or a live/unknown
/// segment size (which cannot be judged this way).
fn mkv_truncation_detail(head: &[u8], file_len: u64) -> Option<String> {
    const EBML_HEADER: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
    const SEGMENT_ID: [u8; 4] = [0x18, 0x53, 0x80, 0x67];
    if !head.starts_with(&EBML_HEADER) {
        return None;
    }
    let (ebml_size, ebml_len, ebml_unknown) = ebml_vint(head, 4)?;
    if ebml_unknown {
        return None;
    }
    let segment_at = 4usize
        .checked_add(ebml_len)?
        .checked_add(ebml_size as usize)?;
    if head.get(segment_at..segment_at + 4)? != SEGMENT_ID {
        return None;
    }
    let (segment_size, segment_len, segment_unknown) = ebml_vint(head, segment_at + 4)?;
    if segment_unknown {
        return None;
    }
    let declared_end = (segment_at as u64)
        .checked_add(4)?
        .checked_add(segment_len as u64)?
        .checked_add(segment_size)?;
    (declared_end > file_len).then(|| {
        format!("the Matroska segment declares {declared_end} bytes, the file has only {file_len}")
    })
}

/// Parses an EBML variable-length integer: `(value, byte length, unknown-size)`.
///
/// The marker bit in the first byte gives the byte length; `value` has the
/// marker removed. An all-ones value is EBML's "unknown size" (live streams).
fn ebml_vint(data: &[u8], at: usize) -> Option<(u64, usize, bool)> {
    let first = *data.get(at)?;
    if first == 0 {
        return None;
    }
    let length = first.leading_zeros() as usize + 1;
    if length > 8 || data.len() < at + length {
        return None;
    }
    let mask = 0x80u8 >> (length - 1);
    let mut value = u64::from(first & (mask - 1));
    for &byte in &data[at + 1..at + length] {
        value = (value << 8) | u64::from(byte);
    }
    let unknown = value == (1u64 << (7 * length)) - 1;
    Some((value, length, unknown))
}

/// `tail` is the last (up to) 128 KiB of an Ogg stream: true when its last
/// **valid** page (CRC checked) is incomplete or lacks the end-of-stream flag.
fn ogg_tail_is_truncated(tail: &[u8]) -> bool {
    let mut end = tail.len();
    while let Some(pos) = find_last(tail, b"OggS", end) {
        // Fixed header (27 bytes) + segment table must both be present.
        if tail.len() >= pos + 27 {
            let version = tail[pos + 4];
            let flags = tail[pos + 5];
            let n_segments = usize::from(tail[pos + 26]);
            if version == 0 && tail.len() >= pos + 27 + n_segments {
                let table = &tail[pos + 27..pos + 27 + n_segments];
                let body_len: usize = table.iter().map(|&b| usize::from(b)).sum();
                let page_len = 27 + n_segments + body_len;
                if pos + page_len <= tail.len()
                    && ogg_crc32(&tail[pos..pos + page_len])
                        == u32::from_le_bytes([
                            tail[pos + 22],
                            tail[pos + 23],
                            tail[pos + 24],
                            tail[pos + 25],
                        ])
                {
                    // A real page. If the bytes end before it does, the cut is
                    // inside it; if it is not the EOS page, the stream stopped
                    // early.
                    return flags & 0x04 == 0;
                }
            }
        }
        if pos == 0 {
            break;
        }
        end = pos;
    }
    // Not even one verifiable page in the tail: the stream cannot be complete.
    true
}

/// The last occurrence of `needle` in `haystack[..end]`.
fn find_last(haystack: &[u8], needle: &[u8], end: usize) -> Option<usize> {
    if needle.is_empty() || end < needle.len() {
        return None;
    }
    (0..=end - needle.len())
        .rev()
        .find(|&index| haystack[index..].starts_with(needle))
}

/// Ogg's page CRC: CRC-32, polynomial `0x04C11DB7`, init 0, no reflection, no
/// final xor, computed with the four checksum bytes treated as zero.
fn ogg_crc32(page: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for (index, &byte) in page.iter().enumerate() {
        let byte = if (22..26).contains(&index) { 0 } else { byte };
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Maps a signed integer PCM sample onto `[-1.0, 1.0]`.
///
/// `full_scale` is the magnitude of the format's **negative** extreme (128,
/// 32_768, 2^23, 2^31), not `MAX` (SUR-LOW-05): dividing by `MAX` maps `MIN` to
/// −1.00003…, outside the normalized interval the rest of the pipeline assumes.
/// The clamp makes that invariant explicit even if a sample overshoots.
fn normalize_pcm(sample: f32, full_scale: f32) -> f32 {
    (sample / full_scale).clamp(-1.0, 1.0)
}

/// The PCM16 rule, shared by the symphonia S16 branch and the WAV fast path so
/// the two produce bit-identical samples.
pub(crate) fn normalize_i16(sample: i16) -> f32 {
    normalize_pcm(f32::from(sample), 32_768.0)
}

/// One decoded frame's value in channel `$channel`, converted to f32 by the
/// closure-shaped `$conv` (each buffer variant has its own sample type).
///
/// The conversion expressions are the exact ones this file has always used; the
/// mono mixer must normalize *before* summing, exactly like
/// [`crate::resample::to_16khz_mono`] does over its interleaved input.
macro_rules! append_frames {
    ($out:expr, $b:expr, $conv:expr, $mono:expr) => {{
        let out = $out;
        let b = $b;
        let convert = $conv;
        let n_frames = b.frames();
        let n_ch = b.spec().channels.count();
        if n_ch == 0 || n_frames == 0 {
        } else if $mono && n_ch != 1 {
            let inv = 1.0f32 / n_ch as f32;
            for i in 0..n_frames {
                let mut sum = 0.0f32;
                for ch in 0..n_ch {
                    sum += convert(b.chan(ch)[i]);
                }
                let sample = sum * inv;
                out.push(if sample.is_finite() { sample } else { 0.0 });
            }
        } else {
            for i in 0..n_frames {
                for ch in 0..n_ch {
                    let sample = convert(b.chan(ch)[i]);
                    out.push(if sample.is_finite() { sample } else { 0.0 });
                }
            }
        }
    }};
}

/// Appends interleaved f32 samples from any `AudioBufferRef` variant.
fn append_samples(out: &mut Vec<f32>, buf: &AudioBufferRef<'_>) {
    match buf {
        AudioBufferRef::F32(b) => append_frames!(out, b, |sample: f32| sample, false),
        AudioBufferRef::F64(b) => append_frames!(out, b, |sample: f64| sample as f32, false),
        AudioBufferRef::S8(b) => {
            append_frames!(
                out,
                b,
                |sample: i8| normalize_pcm(f32::from(sample), 128.0),
                false
            )
        }
        AudioBufferRef::U8(b) => {
            append_frames!(
                out,
                b,
                |sample: u8| (f32::from(sample) - 128.0) / 128.0,
                false
            )
        }
        AudioBufferRef::S16(b) => append_frames!(out, b, normalize_i16, false),
        AudioBufferRef::U16(b) => append_frames!(
            out,
            b,
            |sample: u16| (f32::from(sample) - 32768.0) / 32768.0,
            false
        ),
        AudioBufferRef::S24(b) => append_frames!(
            out,
            b,
            |sample: symphonia::core::sample::i24| normalize_pcm(sample.0 as f32, 8_388_608.0),
            false
        ),
        AudioBufferRef::U24(b) => append_frames!(
            out,
            b,
            |sample: symphonia::core::sample::u24| (sample.0 as f32 - 8_388_608.0) / 8_388_608.0,
            false
        ),
        AudioBufferRef::S32(b) => append_frames!(
            out,
            b,
            |sample: i32| normalize_pcm(sample as f32, 2_147_483_648.0),
            false
        ),
        AudioBufferRef::U32(b) => append_frames!(
            out,
            b,
            |sample: u32| (sample as f32 - 2_147_483_648.0) / 2_147_483_648.0,
            false
        ),
    }
}

/// Appends mono frames from any decoded buffer, averaging channels exactly as
/// [`crate::resample`]'s mixdown does (normalize each channel, sum in channel
/// order, multiply by `1/channels`).
fn append_mono(out: &mut Vec<f32>, buf: &AudioBufferRef<'_>) {
    match buf {
        AudioBufferRef::F32(b) => append_frames!(out, b, |sample: f32| sample, true),
        AudioBufferRef::F64(b) => append_frames!(out, b, |sample: f64| sample as f32, true),
        AudioBufferRef::S8(b) => {
            append_frames!(
                out,
                b,
                |sample: i8| normalize_pcm(f32::from(sample), 128.0),
                true
            )
        }
        AudioBufferRef::U8(b) => {
            append_frames!(
                out,
                b,
                |sample: u8| (f32::from(sample) - 128.0) / 128.0,
                true
            )
        }
        AudioBufferRef::S16(b) => append_frames!(out, b, normalize_i16, true),
        AudioBufferRef::U16(b) => append_frames!(
            out,
            b,
            |sample: u16| (f32::from(sample) - 32768.0) / 32768.0,
            true
        ),
        AudioBufferRef::S24(b) => append_frames!(
            out,
            b,
            |sample: symphonia::core::sample::i24| normalize_pcm(sample.0 as f32, 8_388_608.0),
            true
        ),
        AudioBufferRef::U24(b) => append_frames!(
            out,
            b,
            |sample: symphonia::core::sample::u24| (sample.0 as f32 - 8_388_608.0) / 8_388_608.0,
            true
        ),
        AudioBufferRef::S32(b) => append_frames!(
            out,
            b,
            |sample: i32| normalize_pcm(sample as f32, 2_147_483_648.0),
            true
        ),
        AudioBufferRef::U32(b) => append_frames!(
            out,
            b,
            |sample: u32| (sample as f32 - 2_147_483_648.0) / 2_147_483_648.0,
            true
        ),
    }
}

/// The pre-M26B reference path: decode the whole file into `AudioBuffer`, then
/// resample into a second `Vec<f32>`.
///
/// Production never calls this. It is the acceptance test's "old path" — the
/// exact two full-file allocations M26B removes — so the byte-identical and
/// peak-RSS comparisons run against the code that shipped before the slice.
#[doc(hidden)]
pub fn decode_16khz_mono_in_memory_for_tests(
    input: &std::path::Path,
) -> Result<Vec<f32>, SuramakError> {
    let buffer = decode_file(input)?;
    crate::resample::to_16khz_mono(&buffer)
}

/// Decodes `input` and writes 16 kHz mono f32le to `out_path`, in bounded
/// chunks, then maps the result as a [`PcmSlice`].
///
/// This is the one streaming decode path: no full-file `Vec<f32>` for the
/// decoded audio and no full-file resample buffer. The working set is one
/// decoded packet (the decoder's own buffer), at most one 1024-sample mono
/// pending block and one rubato output chunk — a few tens of KiB, far under the
/// 8 MB sample budget, independent of the recording's duration.
///
/// The bytes are produced by the same rules as
/// [`crate::resample::to_16khz_mono`]: mono mixdown normalizes each channel and
/// sums in channel order; rubato is fed the same 1024-sample chunks with the
/// same final padding; the tail is cut to `round(frames × 16000 / rate)`. That
/// is what makes the output sample-identical, not merely similar.
pub fn decode_to_pcm16k_mono(
    input: &std::path::Path,
    out_path: &std::path::Path,
) -> Result<PcmSlice, SuramakError> {
    decode_to_pcm16k_mono_cancellable(input, out_path, &|| false)
}

/// [`decode_to_pcm16k_mono`] with a cooperative cancellation check per demuxed
/// packet. A cancelled or failed decode removes the partial temp file.
pub fn decode_to_pcm16k_mono_cancellable(
    input: &std::path::Path,
    out_path: &std::path::Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<PcmSlice, SuramakError> {
    decode_to_pcm16k_mono_with_free_space(input, out_path, None, cancelled)
}

/// [`decode_to_pcm16k_mono_cancellable`] with the free-space answer injected
/// (`None` probes the real volume). The preflight refusal is tested this way
/// without filling a disk.
#[doc(hidden)]
pub fn decode_to_pcm16k_mono_with_free_space(
    input: &std::path::Path,
    out_path: &std::path::Path,
    free_bytes: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<PcmSlice, SuramakError> {
    let label = InputLabel::from_path(input);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_to_pcm_inner(input, out_path, free_bytes, cancelled, &label)
    }));
    match outcome {
        Ok(result) => result,
        Err(payload) => Err(SuramakError::DecoderPanic {
            name: label.name.clone(),
            detail: panic_detail(payload.as_ref()),
        }),
    }
}

fn decode_to_pcm_inner(
    input: &std::path::Path,
    out_path: &std::path::Path,
    free_bytes: Option<u64>,
    cancelled: &dyn Fn() -> bool,
    label: &InputLabel,
) -> Result<PcmSlice, SuramakError> {
    if cancelled() {
        return Err(SuramakError::Cancelled);
    }
    let mut file = std::fs::File::open(input)?;
    if let Some(detail) = file_truncation_detail(&mut file)? {
        return Err(SuramakError::Truncated {
            name: label.name.clone(),
            detail,
        });
    }
    file.seek(SeekFrom::Start(0))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = input.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut setup = open_decoder(mss, hint, label)?;
    let initial_rate = setup.rate;
    let declared_frames = setup.declared_frames;
    let duration_is_estimated = setup.duration_is_estimated;

    // Disk preflight before the temp file exists: `duration × 64 000 + 100 MB`
    // without reopening `input` redundantly.
    let duration_ms = declared_frames
        .filter(|frames| *frames > 0)
        .map(|frames| frames.saturating_mul(1000) / u64::from(initial_rate.max(1)));
    let needed = pcm::temp_space_needed(duration_ms);
    let out_dir = out_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let available = free_bytes.or_else(|| crate::download::available_space_bytes(out_dir));
    pcm::check_temp_space(out_dir, needed, available)?;

    // From here on the partial file is this function's to remove: cancellation,
    // a decoder error, a resampler error and a panic all unwind through the
    // guard. Only the successful `PcmSlice::open_temp` disarms it.
    let mut guard = TempPcmGuard::new(out_path.to_path_buf());
    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let file = open_opts.open(out_path)?;
    let mut writer = Pcm16kWriter::new(file, initial_rate)?;

    let mut frames_decoded = 0u64;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_packets(
            &mut setup,
            &mut frames_decoded,
            cancelled,
            &mut |chunk| match chunk {
                PacketChunk::Audio(buf) => writer.push(buf),
                PacketChunk::Silence { frames, .. } => writer.push_silence(frames),
            },
        )
    }));
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(err),
        Err(payload) => {
            return Err(SuramakError::DecoderPanic {
                name: label.name.clone(),
                detail: panic_detail(payload.as_ref()),
            });
        }
    }

    let rate = writer.rate;
    if frames_decoded == 0 {
        return Err(SuramakError::NoAudioData);
    }
    if let Some(err) = truncation_error(
        label,
        declared_frames,
        frames_decoded,
        rate,
        duration_is_estimated,
    ) {
        return Err(err);
    }
    writer.finish()?;

    let slice = PcmSlice::open_temp(out_path)?;
    guard.disarm();
    Ok(slice)
}

/// Deletes a partial temp file unless the decode committed it.
struct TempPcmGuard {
    path: std::path::PathBuf,
    armed: bool,
}

impl TempPcmGuard {
    fn new(path: std::path::PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempPcmGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The 1024-sample chunk `to_16khz_mono` feeds rubato, kept identical so the
/// streaming state machine sees the same input sequence.
const STREAM_CHUNK_SAMPLES: usize = 1024;
/// Flush the little-endian byte staging buffer at 64 KiB.
const STREAM_BYTE_BUFFER: usize = 64 * 1024;

/// Incremental 16 kHz mono f32le writer.
///
/// Resident samples: `pending` (one decoded packet's mono frames, drained every
/// 1024) + `chunk` (1024) + rubato's internal FFT buffers + one output chunk.
/// For a 4096-frame packet that is under 20 KiB of f32; the writer never holds
/// a whole-file buffer.
struct Pcm16kWriter {
    file: std::fs::File,
    bytes: Vec<u8>,
    pending: Vec<f32>,
    chunk: Vec<f32>,
    resampler: Option<FftFixedIn<f32>>,
    out_buf: Vec<Vec<f32>>,
    remaining_skip: usize,
    rate: u32,
    spec_initialized: bool,
    mono_frames: u64,
    written_samples: u64,
}

impl Pcm16kWriter {
    fn new(file: std::fs::File, rate: u32) -> Result<Self, SuramakError> {
        let mut writer = Self {
            file,
            bytes: Vec::with_capacity(STREAM_BYTE_BUFFER),
            pending: Vec::with_capacity(STREAM_CHUNK_SAMPLES * 2),
            chunk: vec![0.0; STREAM_CHUNK_SAMPLES],
            resampler: None,
            out_buf: Vec::new(),
            remaining_skip: 0,
            rate,
            spec_initialized: false,
            mono_frames: 0,
            written_samples: 0,
        };
        writer.configure_rate(rate)?;
        Ok(writer)
    }

    fn configure_rate(&mut self, rate: u32) -> Result<(), SuramakError> {
        self.rate = rate.max(1);
        if self.rate == TARGET_RATE {
            self.resampler = None;
            self.out_buf.clear();
            self.remaining_skip = 0;
        } else {
            let resampler = FftFixedIn::<f32>::new(
                self.rate as usize,
                TARGET_RATE as usize,
                STREAM_CHUNK_SAMPLES,
                2,
                1,
            )
            .map_err(|e| SuramakError::ResamplerInit(format!("resampler init: {e}")))?;
            self.remaining_skip = resampler.output_delay();
            self.out_buf = resampler.output_buffer_allocate(true);
            self.resampler = Some(resampler);
        }
        Ok(())
    }

    fn push(&mut self, buf: &AudioBufferRef<'_>) -> Result<(), SuramakError> {
        if !self.spec_initialized {
            self.spec_initialized = true;
            let actual_rate = buf.spec().rate;
            if actual_rate > 0 && actual_rate != self.rate && self.mono_frames == 0 {
                self.configure_rate(actual_rate)?;
            }
        }
        self.mono_frames += buf.frames() as u64;
        append_mono(&mut self.pending, buf);
        self.drain_pending()
    }

    fn push_silence(&mut self, frames: usize) -> Result<(), SuramakError> {
        if frames == 0 {
            return Ok(());
        }
        self.mono_frames += frames as u64;
        self.pending
            .resize(self.pending.len().saturating_add(frames), 0.0);
        self.drain_pending()
    }

    fn drain_pending(&mut self) -> Result<(), SuramakError> {
        if self.resampler.is_none() {
            return self.write_pending();
        }
        while self.pending.len() >= STREAM_CHUNK_SAMPLES {
            self.chunk
                .copy_from_slice(&self.pending[..STREAM_CHUNK_SAMPLES]);
            self.pending.drain(..STREAM_CHUNK_SAMPLES);
            self.process_chunk()?;
        }
        Ok(())
    }

    fn process_chunk(&mut self) -> Result<(), SuramakError> {
        let written = {
            let resampler = self.resampler.as_mut().expect("resampler present");
            let (_, written) =
                resampler.process_into_buffer(&[self.chunk.as_slice()], &mut self.out_buf, None)?;
            written
        };
        if self.remaining_skip >= written {
            self.remaining_skip -= written;
            return Ok(());
        }
        let start = self.remaining_skip;
        self.remaining_skip = 0;
        let out_buf = std::mem::take(&mut self.out_buf);
        let result = self.write_samples(&out_buf[0][start..written]);
        self.out_buf = out_buf;
        result
    }

    fn write_pending(&mut self) -> Result<(), SuramakError> {
        let pending = std::mem::take(&mut self.pending);
        let result = self.write_samples(&pending);
        self.pending = pending;
        self.pending.clear();
        result
    }

    fn finish(mut self) -> Result<(), SuramakError> {
        if self.resampler.is_some() {
            if !self.pending.is_empty() {
                let len = self.pending.len();
                self.chunk[..len].copy_from_slice(&self.pending);
                self.chunk[len..].fill(0.0);
                self.pending.clear();
                self.process_chunk()?;
            }
            let expected = ((self.mono_frames as f64 * f64::from(TARGET_RATE))
                / f64::from(self.rate))
            .round() as u64;
            self.chunk.fill(0.0);
            while self.written_samples < expected {
                let before = self.written_samples;
                self.process_chunk()?;
                if self.written_samples == before && self.remaining_skip == 0 {
                    break;
                }
            }
            self.flush_bytes()?;
            let bytes = expected.min(self.written_samples) * 4;
            self.file.set_len(bytes)?;
        } else {
            self.write_pending()?;
            self.flush_bytes()?;
        }
        self.file.flush()?;
        Ok(())
    }

    fn write_samples(&mut self, samples: &[f32]) -> Result<(), SuramakError> {
        self.written_samples += samples.len() as u64;
        #[cfg(target_endian = "little")]
        {
            let raw: &[u8] = bytemuck::cast_slice(samples);
            let mut offset = 0usize;
            while offset < raw.len() {
                let space = STREAM_BYTE_BUFFER.saturating_sub(self.bytes.len());
                if space == 0 {
                    self.flush_bytes()?;
                    continue;
                }
                let take = (raw.len() - offset).min(space);
                self.bytes.extend_from_slice(&raw[offset..offset + take]);
                offset += take;
                if self.bytes.len() >= STREAM_BYTE_BUFFER {
                    self.flush_bytes()?;
                }
            }
        }
        #[cfg(not(target_endian = "little"))]
        {
            for sample in samples {
                self.bytes.extend_from_slice(&sample.to_le_bytes());
                if self.bytes.len() >= STREAM_BYTE_BUFFER {
                    self.flush_bytes()?;
                }
            }
        }
        Ok(())
    }

    fn flush_bytes(&mut self) -> Result<(), SuramakError> {
        if !self.bytes.is_empty() {
            self.file.write_all(&self.bytes)?;
            self.bytes.clear();
        }
        Ok(())
    }
}

/// The audio duration of a file, read from the container's headers — **no
/// samples are decoded** (a 2-hour file costs one seek, not two hours of CPU).
///
/// M14e: the transcribe card interpolates its progress bar between whisper's
/// (sparse) progress events using the wall clock against this duration, so the
/// bar moves on short files instead of sitting at 0 %.
///
/// `None` when the container does not carry a frame count (a headerless MP3, a
/// stream) — callers must stay honest about the missing size ("estimating")
/// rather than invent one. The value is the *nominal* duration: a container
/// with a wrong header yields a wrong estimate, which is exactly what the 97 %
/// clamp is for.
pub fn probe_duration_ms(path: &std::path::Path) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)?;
    let params = &track.codec_params;
    let frames = params.n_frames?;
    if frames == 0 {
        return None;
    }
    // Frame count over the sample rate is the normal answer (wav/flac/mp4).
    if let Some(rate) = params.sample_rate.filter(|rate| *rate > 0) {
        return Some(frames.saturating_mul(1000) / u64::from(rate));
    }
    // A container that only knows its timebase still answers honestly.
    let time = params.time_base?.calc_time(frames);
    Some(
        time.seconds
            .saturating_mul(1000)
            .saturating_add((time.frac * 1000.0).round() as u64),
    )
}

/// Writes f32 samples to a WAV file using hound.
pub fn write_wav(
    path: &std::path::Path,
    samples: &[f32],
    rate: u32,
    channels: u16,
) -> Result<(), SuramakError> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    for &s in samples {
        writer
            .write_sample(s)
            .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    }
    writer
        .finalize()
        .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    Ok(())
}

/// Writes f32 samples to a WAV file as **16-bit signed PCM** (additive sibling of
/// [`write_wav`], which stays 32-bit float for its existing callers).
///
/// M3 recordings use this: 16 kHz mono i16 is both the smallest sane intermediate
/// (~115 MB/hour vs ~230 MB/h f32) and the sample depth whisper's decode step
/// yields anyway. Samples are clamped to `i16` range and rounded to nearest.
pub fn write_wav_i16(
    path: &std::path::Path,
    samples: &[f32],
    rate: u32,
    channels: u16,
) -> Result<(), SuramakError> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    for &s in samples {
        let scaled = (s * f32::from(i16::MAX)).round();
        let value = scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        writer
            .write_sample(value)
            .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    }
    writer
        .finalize()
        .map_err(|e| SuramakError::Io(std::io::Error::other(e.to_string())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SUR-LOW-05: every signed integer width must map `MIN` to exactly −1.0 and
    /// `MAX` to just under +1.0 — the asymmetry of `/MAX` pushed the negative
    /// peak past the normalized range (and into whisper's input).
    #[test]
    fn signed_pcm_normalization_is_symmetric_at_full_scale() {
        // 8-bit: -128 → -1.0, 127 → 0.9921875
        assert_eq!(normalize_pcm(i8::MIN as f32, 128.0), -1.0);
        assert!((normalize_pcm(i8::MAX as f32, 128.0) - 127.0 / 128.0).abs() < 1e-6);
        // 16-bit: the width the audit cited (-32768 → -1.0000305 before the fix).
        assert_eq!(normalize_pcm(i16::MIN as f32, 32_768.0), -1.0);
        assert!((normalize_pcm(i16::MAX as f32, 32_768.0) - 32_767.0 / 32_768.0).abs() < 1e-6);
        // 24-bit and 32-bit use the same rule (symphonia's i24/i32 sources).
        assert_eq!(normalize_pcm(-8_388_608.0, 8_388_608.0), -1.0);
        assert_eq!(normalize_pcm(-2_147_483_648.0, 2_147_483_648.0), -1.0);
        // Digital silence stays zero, and no value escapes the interval.
        assert_eq!(normalize_pcm(0.0, 32_768.0), 0.0);
        assert_eq!(normalize_pcm(40_000.0, 32_768.0), 1.0);
        assert_eq!(normalize_pcm(-40_000.0, 32_768.0), -1.0);
    }

    /// M14e: the duration probe reads the header and never decodes samples —
    /// a 2 s WAV answers ~2000 ms, a file that is not audio answers `None`
    /// (the card then says "estimating" instead of inventing a size).
    #[test]
    fn the_duration_probe_reads_headers_and_refuses_what_it_cannot_know() {
        let dir = std::env::temp_dir().join(format!("suramak-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let wav = dir.join("two-seconds.wav");
        let samples = vec![0.0f32; 32_000];
        write_wav(&wav, &samples, 16_000, 1).expect("write the fixture");
        let ms = probe_duration_ms(&wav).expect("a WAV header carries its frame count");
        assert!(
            (1_990..=2_010).contains(&ms),
            "2 s at 16 kHz must probe as ~2000 ms, got {ms}"
        );

        // A file that is not audio (and a missing file) answer `None`.
        let junk = dir.join("not-audio.txt");
        std::fs::write(&junk, b"hello").unwrap();
        assert_eq!(probe_duration_ms(&junk), None);
        assert_eq!(probe_duration_ms(&dir.join("missing.wav")), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A synthetic Ogg page (one lacing segment) with a valid CRC.
    fn ogg_page(flags: u8, sequence: u32, body: &[u8]) -> Vec<u8> {
        assert!(body.len() < 255);
        let mut page = Vec::new();
        page.extend_from_slice(b"OggS");
        page.push(0); // version
        page.push(flags); // 0x04 = end of stream
        page.extend_from_slice(&0u64.to_le_bytes()); // granule
        page.extend_from_slice(&1u32.to_le_bytes()); // serial
        page.extend_from_slice(&sequence.to_le_bytes());
        page.extend_from_slice(&[0, 0, 0, 0]); // checksum placeholder
        page.push(1); // one segment
        page.push(body.len() as u8);
        page.extend_from_slice(body);
        let crc = ogg_crc32(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    #[test]
    fn the_ogg_tail_check_requires_a_complete_end_of_stream_page() {
        // One complete EOS page: not truncated.
        let complete = ogg_page(0x04, 0, b"last packet");
        assert!(!ogg_tail_is_truncated(&complete));

        // A page without the EOS flag: the stream stopped early.
        let no_eos = ogg_page(0x00, 0, b"more to come");
        assert!(ogg_tail_is_truncated(&no_eos));

        // A body cut short: the last verifiable page is the earlier, non-EOS one.
        let mut cut = ogg_page(0x00, 0, b"first page");
        cut.extend_from_slice(&ogg_page(0x04, 1, b"final page body"));
        cut.truncate(cut.len() - 5);
        assert!(ogg_tail_is_truncated(&cut));

        // Complete multi-page stream: the last page carries EOS.
        let mut two = ogg_page(0x00, 0, b"first page");
        two.extend_from_slice(&ogg_page(0x04, 1, b"final page"));
        assert!(!ogg_tail_is_truncated(&two));

        // Garbage without any page: cannot be a complete stream.
        assert!(ogg_tail_is_truncated(b"not an ogg page"));
    }

    #[test]
    fn the_matroska_segment_size_is_checked_against_the_file_length() {
        // EBML header (4-byte id, 1-byte size = 12, 12 zero bytes) then a
        // Segment (4-byte id, 1-byte size) with a 7-byte body.
        let mut head = vec![0x1A, 0x45, 0xDF, 0xA3, 0x8C];
        head.extend_from_slice(&[0u8; 12]);
        head.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x87]);
        head.extend_from_slice(&[0u8; 7]);
        let total = head.len() as u64;
        assert_eq!(mkv_truncation_detail(&head, total), None);
        let detail = mkv_truncation_detail(&head, total - 5).expect("short file");
        assert!(detail.contains("declares"), "{detail}");

        // Unknown segment size (all value bits set) cannot be judged.
        let mut live = vec![0x1A, 0x45, 0xDF, 0xA3, 0x8C];
        live.extend_from_slice(&[0u8; 12]);
        live.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0xFF]);
        assert_eq!(mkv_truncation_detail(&live, 10), None);
        // A non-Matroska file is not our business.
        assert_eq!(mkv_truncation_detail(b"OggSxxxx", 8), None);
    }

    #[test]
    fn ebml_vints_decode_their_marker_length_and_unknown_size() {
        assert_eq!(ebml_vint(&[0x80], 0), Some((0, 1, false)));
        assert_eq!(ebml_vint(&[0x81], 0), Some((1, 1, false)));
        assert_eq!(ebml_vint(&[0x40, 0x01], 0), Some((1, 2, false)));
        assert_eq!(ebml_vint(&[0xFF], 0), Some((127, 1, true)));
        assert_eq!(ebml_vint(&[0x00], 0), None);
    }

    #[test]
    fn estimated_mp3_duration_drift_does_not_falsely_reject_long_cbr_files() {
        let label = InputLabel::new("lecture-90min.mp3");
        let rate = 44_100u32;
        let declared_90m = u64::from(rate) * 90 * 60;
        let decoded_89m40s = u64::from(rate) * (89 * 60 + 40);
        // Exact containers still reject a 20s shortfall as truncated.
        assert!(matches!(
            truncation_error(&label, Some(declared_90m), decoded_89m40s, rate, false),
            Some(SuramakError::Truncated { .. })
        ));
        // Estimated MP3 headers accept a clean EOF without false truncation.
        assert!(truncation_error(&label, Some(declared_90m), decoded_89m40s, rate, true).is_none());
    }

    #[test]
    fn single_corrupt_mp3_frame_is_skipped_without_aborting_decode() {
        let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio/en.mp3");
        let mut bytes = std::fs::read(&fixture).expect("read en.mp3");
        let mid = bytes.len() / 2;
        for b in &mut bytes[mid..mid + 12] {
            *b ^= 0xFF;
        }
        let buf = decode_bytes(bytes, Some("mp3")).expect("corrupt mid-frame should not abort");
        assert!(!buf.samples.is_empty());
        assert!(buf.samples.iter().all(|s| s.is_finite()));
    }
}

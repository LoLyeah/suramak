//! Crash-atomic 16 kHz mono PCM16 → RFC 7845 Ogg-Opus encoder.
//!
//! Reuses the bundled `libopus` already linked via `symphonia-adapter-libopus`
//! (`opusic-sys 0.7.5`, zero new dependencies) so saved-for-later recordings
//! can be stored at roughly ~10× smaller size than raw 16 kHz PCM16 WAV.

use std::ffi::c_int;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::SuramakError;

/// Required input sample rate (matches Suramak's 16 kHz recording pipeline).
pub const INPUT_RATE: u32 = 16_000;
/// 20 ms frame at 16 kHz.
const FRAME_SAMPLES: usize = 320;
/// 20 ms granule step at Opus's mandatory 48 kHz granule clock.
const GRANULE_STEP_48K: u64 = 960;
/// Voice-tuned VBR bitrate (~180 KB/min, ~10.7× smaller than 1.92 MB/min WAV).
const TARGET_BITRATE_BPS: i32 = 24_000;
/// Safe upper bound for one 20 ms Opus packet.
const MAX_PACKET_BYTES: usize = 4_000;
/// Target packets per Ogg page (~500 ms per page).
const PACKETS_PER_PAGE: usize = 25;

/// RAII wrapper around `opusic_sys::OpusEncoder`.
struct OpusEnc(*mut opusic_sys::OpusEncoder);

impl OpusEnc {
    fn new_16khz_mono_voip() -> Result<(Self, i32), SuramakError> {
        let mut err: c_int = 0;
        let ptr = unsafe {
            opusic_sys::opus_encoder_create(
                INPUT_RATE as i32,
                1,
                opusic_sys::OPUS_APPLICATION_VOIP,
                &mut err,
            )
        };
        if err != opusic_sys::OPUS_OK || ptr.is_null() {
            return Err(SuramakError::AudioEncode(format!(
                "opus_encoder_create failed with code {err}"
            )));
        }
        let enc = Self(ptr);

        let rc = unsafe {
            opusic_sys::opus_encoder_ctl(
                enc.0,
                opusic_sys::OPUS_SET_BITRATE_REQUEST,
                TARGET_BITRATE_BPS as c_int,
            )
        };
        if rc != opusic_sys::OPUS_OK {
            return Err(SuramakError::AudioEncode(format!(
                "opus bitrate ctl failed with code {rc}"
            )));
        }

        let rc = unsafe {
            opusic_sys::opus_encoder_ctl(
                enc.0,
                opusic_sys::OPUS_SET_SIGNAL_REQUEST,
                opusic_sys::OPUS_SIGNAL_VOICE,
            )
        };
        if rc != opusic_sys::OPUS_OK {
            return Err(SuramakError::AudioEncode(format!(
                "opus signal ctl failed with code {rc}"
            )));
        }

        let rc = unsafe {
            opusic_sys::opus_encoder_ctl(enc.0, opusic_sys::OPUS_SET_VBR_REQUEST, 1 as c_int)
        };
        if rc != opusic_sys::OPUS_OK {
            return Err(SuramakError::AudioEncode(format!(
                "opus vbr ctl failed with code {rc}"
            )));
        }

        let mut lookahead_16k: c_int = 0;
        let rc = unsafe {
            opusic_sys::opus_encoder_ctl(
                enc.0,
                opusic_sys::OPUS_GET_LOOKAHEAD_REQUEST,
                &mut lookahead_16k as *mut c_int,
            )
        };
        if rc != opusic_sys::OPUS_OK {
            return Err(SuramakError::AudioEncode(format!(
                "opus lookahead ctl failed with code {rc}"
            )));
        }
        Ok((enc, lookahead_16k.max(0)))
    }

    fn encode_frame(&mut self, pcm: &[i16], out: &mut [u8]) -> Result<usize, SuramakError> {
        let len = unsafe {
            opusic_sys::opus_encode(
                self.0,
                pcm.as_ptr(),
                FRAME_SAMPLES as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if len < 0 {
            return Err(SuramakError::AudioEncode(format!(
                "opus_encode failed with code {len}"
            )));
        }
        Ok(len as usize)
    }
}

impl Drop for OpusEnc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                opusic_sys::opus_encoder_destroy(self.0);
            }
        }
    }
}

const fn build_ogg_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04c1_1db7;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const OGG_CRC32_TABLE: [u32; 256] = build_ogg_crc32_table();

/// Computes the standard Ogg CRC-32 (polynomial `0x04c11db7`, MSB-first, init 0, no final xor).
fn ogg_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &byte in data {
        let idx = ((crc >> 24) as u8 ^ byte) as usize;
        crc = (crc << 8) ^ OGG_CRC32_TABLE[idx];
    }
    crc
}

/// Pure-Rust RFC 3533 Ogg page muxer.
struct OggWriter<W: Write> {
    writer: W,
    serial: u32,
    sequence: u32,
}

impl<W: Write> OggWriter<W> {
    fn new(writer: W, serial: u32) -> Self {
        Self {
            writer,
            serial,
            sequence: 0,
        }
    }

    fn write_page(
        &mut self,
        header_type: u8,
        granule: u64,
        packets: &[&[u8]],
    ) -> Result<(), SuramakError> {
        let mut segments: Vec<u8> = Vec::new();
        let mut body_len: usize = 0;
        for pkt in packets {
            let mut rem = pkt.len();
            body_len += rem;
            while rem >= 255 {
                segments.push(255);
                rem -= 255;
            }
            segments.push(rem as u8);
        }
        debug_assert!(segments.len() <= 255);

        let mut page = Vec::with_capacity(27 + segments.len() + body_len);
        page.extend_from_slice(b"OggS");
        page.push(0); // stream_structure_version
        page.push(header_type);
        page.extend_from_slice(&granule.to_le_bytes());
        page.extend_from_slice(&self.serial.to_le_bytes());
        page.extend_from_slice(&self.sequence.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
        page.push(segments.len() as u8);
        page.extend_from_slice(&segments);
        for pkt in packets {
            page.extend_from_slice(pkt);
        }

        let crc = ogg_crc32(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        self.sequence = self.sequence.wrapping_add(1);
        self.writer
            .write_all(&page)
            .map_err(|err| SuramakError::AudioEncode(format!("could not write ogg page: {err}")))
    }

    fn into_inner(self) -> W {
        self.writer
    }
}

fn lacing_segments(packet_len: usize) -> usize {
    (packet_len / 255) + 1
}

/// Encodes 16 kHz mono PCM16 samples into an RFC 7845 Ogg-Opus file atomically.
///
/// Writes to `<out_path>.part`, flushes and fsyncs, then renames into place.
/// Returns the final compressed file size in bytes.
pub fn encode_pcm16_16khz_mono_to_opus(
    samples: &[i16],
    out_path: &Path,
) -> Result<u64, SuramakError> {
    let mut cursor = 0usize;
    encode_pcm16_stream_to_opus(out_path, |frame| {
        if cursor >= samples.len() {
            return Ok(0);
        }
        let take = (samples.len() - cursor).min(frame.len());
        frame[..take].copy_from_slice(&samples[cursor..cursor + take]);
        cursor += take;
        Ok(take)
    })
}

/// Streams 16 kHz mono PCM16 frames from `read_frame` into an RFC 7845 Ogg-Opus
/// file atomically, using bounded (< 8 KiB) memory regardless of recording length.
fn encode_pcm16_stream_to_opus(
    out_path: &Path,
    mut read_frame: impl FnMut(&mut [i16; FRAME_SAMPLES]) -> Result<usize, SuramakError>,
) -> Result<u64, SuramakError> {
    let (mut encoder, lookahead_16k) = OpusEnc::new_16khz_mono_voip()?;
    let pre_skip_48k: u16 = (lookahead_16k.max(0) as u32)
        .saturating_mul(3)
        .min(u32::from(u16::MAX)) as u16;
    let lookahead_samples = lookahead_16k.max(0) as usize;

    let part_path = PathBuf::from(format!("{}.part", out_path.display()));
    let write_result = (|| -> Result<u64, SuramakError> {
        let file = File::create(&part_path).map_err(|err| {
            SuramakError::AudioEncode(format!("could not create {}: {err}", part_path.display()))
        })?;
        let serial = 0x5355_5241; // "SURA"
        let mut ogg = OggWriter::new(BufWriter::new(file), serial);

        // Page 0: OpusHead (BOS).
        let mut head = [0u8; 19];
        head[0..8].copy_from_slice(b"OpusHead");
        head[8] = 1; // version
        head[9] = 1; // mono
        head[10..12].copy_from_slice(&pre_skip_48k.to_le_bytes());
        head[12..16].copy_from_slice(&INPUT_RATE.to_le_bytes());
        head[16..18].copy_from_slice(&0i16.to_le_bytes()); // output gain
        head[18] = 0; // mapping family 0
        ogg.write_page(0x02, 0, &[&head])?;

        // Page 1: OpusTags.
        let vendor = b"suramak";
        let mut tags = Vec::with_capacity(8 + 4 + vendor.len() + 4);
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes()); // 0 user comments
        ogg.write_page(0x00, 0, &[&tags])?;

        // Audio pages — streamed one 20 ms frame (320 i16) at a time.
        let mut frame = [0i16; FRAME_SAMPLES];
        let mut pkt_buf = vec![0u8; MAX_PACKET_BYTES];
        let mut page_packets: Vec<Vec<u8>> = Vec::with_capacity(PACKETS_PER_PAGE);
        let mut page_segments: usize = 0;
        let mut total_samples: u64 = 0;
        let mut pkt_idx: u64 = 0;
        let mut trailing_pad_in_last_frame: usize = 0;

        let push_frame = |encoder: &mut OpusEnc,
                          ogg: &mut OggWriter<BufWriter<File>>,
                          frame: &[i16; FRAME_SAMPLES],
                          pkt_buf: &mut [u8],
                          page_packets: &mut Vec<Vec<u8>>,
                          page_segments: &mut usize,
                          pkt_idx: &mut u64|
         -> Result<(), SuramakError> {
            let encoded_len = encoder.encode_frame(frame, pkt_buf)?;
            let segs = lacing_segments(encoded_len);
            if !page_packets.is_empty()
                && (page_packets.len() >= PACKETS_PER_PAGE || *page_segments + segs > 255)
            {
                let refs: Vec<&[u8]> = page_packets.iter().map(Vec::as_slice).collect();
                ogg.write_page(0x00, pkt_idx.saturating_mul(GRANULE_STEP_48K), &refs)?;
                page_packets.clear();
                *page_segments = 0;
            }
            page_packets.push(pkt_buf[..encoded_len].to_vec());
            *page_segments += segs;
            *pkt_idx += 1;
            Ok(())
        };

        loop {
            let read = read_frame(&mut frame)?;
            if read == 0 {
                break;
            }
            total_samples = total_samples.saturating_add(read as u64);
            if read < FRAME_SAMPLES {
                frame[read..].fill(0);
                trailing_pad_in_last_frame = FRAME_SAMPLES - read;
                push_frame(
                    &mut encoder,
                    &mut ogg,
                    &frame,
                    &mut pkt_buf,
                    &mut page_packets,
                    &mut page_segments,
                    &mut pkt_idx,
                )?;
                break;
            }
            push_frame(
                &mut encoder,
                &mut ogg,
                &frame,
                &mut pkt_buf,
                &mut page_packets,
                &mut page_segments,
                &mut pkt_idx,
            )?;
        }

        // Flush remaining encoder lookahead (or emit at least one silent frame for empty input).
        let remaining_lookahead = if pkt_idx == 0 {
            lookahead_samples.max(FRAME_SAMPLES)
        } else {
            lookahead_samples.saturating_sub(trailing_pad_in_last_frame)
        };
        let extra_frames = remaining_lookahead.div_ceil(FRAME_SAMPLES);
        frame.fill(0);
        for _ in 0..extra_frames {
            push_frame(
                &mut encoder,
                &mut ogg,
                &frame,
                &mut pkt_buf,
                &mut page_packets,
                &mut page_segments,
                &mut pkt_idx,
            )?;
        }

        let end_granule_48k = (u64::from(pre_skip_48k) + total_samples.saturating_mul(3))
            .min(pkt_idx.saturating_mul(GRANULE_STEP_48K));

        if !page_packets.is_empty() {
            let refs: Vec<&[u8]> = page_packets.iter().map(Vec::as_slice).collect();
            ogg.write_page(0x04, end_granule_48k, &refs)?;
        }

        let mut buf_writer = ogg.into_inner();
        buf_writer.flush().map_err(|err| {
            SuramakError::AudioEncode(format!("could not flush {}: {err}", part_path.display()))
        })?;
        let file = buf_writer.into_inner().map_err(|err| {
            SuramakError::AudioEncode(format!("could not finish {}: {err}", part_path.display()))
        })?;
        file.sync_all().map_err(|err| {
            SuramakError::AudioEncode(format!("could not sync {}: {err}", part_path.display()))
        })?;
        drop(file);

        crate::fs_util::rename_with_retry(&part_path, out_path).map_err(|err| {
            SuramakError::AudioEncode(format!(
                "could not rename {} to {}: {err}",
                part_path.display(),
                out_path.display()
            ))
        })?;
        let bytes = fs::metadata(out_path)
            .map_err(|err| {
                SuramakError::AudioEncode(format!("could not stat {}: {err}", out_path.display()))
            })?
            .len();
        Ok(bytes)
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    write_result
}

/// Compresses a 16 kHz mono 16-bit PCM WAV file into a sibling `.opus` file and
/// removes the original WAV only after the compressed file is verified on disk.
///
/// Streams 20 ms frames directly from a buffered reader so peak memory stays
/// under a few kilobytes even on multi-hour recordings.
pub fn compress_wav_to_opus(wav_path: &Path) -> Result<(PathBuf, u64), SuramakError> {
    let reader = hound::WavReader::open(wav_path).map_err(|err| {
        SuramakError::AudioEncode(format!("could not open WAV {}: {err}", wav_path.display()))
    })?;
    let spec = reader.spec();
    if spec.sample_rate != INPUT_RATE
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(SuramakError::AudioEncode(format!(
            "unsupported WAV format for Opus compression ({} Hz, {} ch, {}-bit {:?}); expected 16 kHz mono PCM16",
            spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
        )));
    }
    let mut sample_iter = reader.into_samples::<i16>();
    let opus_path = wav_path.with_extension("opus");
    let bytes = encode_pcm16_stream_to_opus(&opus_path, |frame| {
        let mut count = 0usize;
        while count < frame.len() {
            match sample_iter.next() {
                Some(Ok(sample)) => {
                    frame[count] = sample;
                    count += 1;
                }
                Some(Err(err)) => {
                    return Err(SuramakError::AudioEncode(format!(
                        "could not read WAV {}: {err}",
                        wav_path.display()
                    )));
                }
                None => break,
            }
        }
        Ok(count)
    })?;
    drop(sample_iter);
    if bytes == 0 || !opus_path.is_file() {
        return Err(SuramakError::AudioEncode(format!(
            "compressed Opus file {} is missing or empty",
            opus_path.display()
        )));
    }
    match fs::remove_file(wav_path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::warn!(
                "could not remove original WAV {} after Opus compression: {err}",
                wav_path.display()
            );
        }
    }
    Ok((opus_path, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn write_sine_wav(path: &Path, sample_count: usize, freq_hz: f32) -> u64 {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: INPUT_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).expect("create wav");
        for i in 0..sample_count {
            let t = i as f32 / INPUT_RATE as f32;
            let sample = ((t * freq_hz * TAU).sin() * 0.4 * f32::from(i16::MAX)) as i16;
            writer.write_sample(sample).expect("write sample");
        }
        writer.finalize().expect("finalize wav");
        fs::metadata(path).expect("wav metadata").len()
    }

    #[test]
    fn compresses_16khz_wav_to_opus_and_decodes_via_symphonia() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("field-note.wav");
        let wav_bytes = write_sine_wav(&wav_path, INPUT_RATE as usize * 3, 440.0);

        let (opus_path, opus_bytes) = compress_wav_to_opus(&wav_path).expect("compress to opus");
        assert!(!wav_path.exists(), "original WAV should be removed");
        assert!(opus_path.is_file(), "Opus file should exist");
        assert_eq!(opus_path.extension().and_then(|s| s.to_str()), Some("opus"));
        assert!(
            opus_bytes.saturating_mul(5) < wav_bytes,
            "expected >=5x compression (wav={wav_bytes}, opus={opus_bytes})"
        );

        let decoded = crate::decode::decode_file(&opus_path).expect("decode generated opus");
        let duration_ms = (decoded.samples.len() as i64) * 1000 / i64::from(decoded.rate);
        assert!(
            (duration_ms - 3_000).abs() <= 150,
            "decoded duration {duration_ms} ms should be ~3000 ms"
        );
        let rms = (decoded.samples.iter().map(|s| s * s).sum::<f32>()
            / decoded.samples.len().max(1) as f32)
            .sqrt();
        assert!(
            rms > 0.05,
            "decoded audio should have non-zero RMS, got {rms}"
        );
    }

    #[test]
    fn handles_non_multiple_and_short_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("short.wav");
        write_sine_wav(&wav_path, 2_417, 330.0);

        let (opus_path, opus_bytes) = compress_wav_to_opus(&wav_path).expect("compress short wav");
        assert!(opus_bytes > 0);
        assert!(!wav_path.exists());

        let decoded = crate::decode::decode_file(&opus_path).expect("decode short opus");
        let duration_ms = (decoded.samples.len() as i64) * 1000 / i64::from(decoded.rate);
        assert!(
            (80..=300).contains(&duration_ms),
            "unexpected short decoded duration: {duration_ms} ms"
        );
    }

    #[test]
    fn ogg_crc32_lut_matches_bitwise_reference() {
        fn bitwise_ref(data: &[u8]) -> u32 {
            let mut crc: u32 = 0;
            for &byte in data {
                crc ^= u32::from(byte) << 24;
                for _ in 0..8 {
                    crc = if (crc & 0x8000_0000) != 0 {
                        (crc << 1) ^ 0x04c1_1db7
                    } else {
                        crc << 1
                    };
                }
            }
            crc
        }
        for payload in [
            b"".as_slice(),
            b"OggS",
            b"OpusHead\x01\x01\x38\x01\x80\x3e\x00\x00\x00\x00\x00",
            b"The quick brown fox jumps over the lazy dog 1234567890",
        ] {
            assert_eq!(ogg_crc32(payload), bitwise_ref(payload));
        }
    }

    #[test]
    fn streaming_wav_encoder_matches_in_memory_slice_encoder_bit_for_bit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("parity.wav");
        let slice_opus = dir.path().join("slice.opus");
        let sample_count = FRAME_SAMPLES * 7 + 113;
        write_sine_wav(&wav_path, sample_count, 520.0);

        let samples: Vec<i16> = hound::WavReader::open(&wav_path)
            .expect("open")
            .into_samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .expect("read");
        encode_pcm16_16khz_mono_to_opus(&samples, &slice_opus).expect("slice encode");
        let (stream_opus, _) = compress_wav_to_opus(&wav_path).expect("stream encode");

        assert_eq!(
            fs::read(&slice_opus).expect("read slice opus"),
            fs::read(&stream_opus).expect("read stream opus"),
            "streaming WAV compression must be byte-identical to slice encoding"
        );
    }
}

//! Minimal ISO/IEC 14496-12 MP4 muxer for H.264, HEVC and AV1 video (pure Rust).
//!
//! Layout written by [`Mp4Writer`]:
//!
//! ```text
//! ftyp  (major "isom", compatible isom/iso2/avc1/mp41)
//! mdat  (64-bit "largesize" header; AVCC samples, contiguous)
//! moov
//!   mvhd  (timescale 1000)
//!   trak
//!     tkhd
//!     mdia
//!       mdhd  (timescale 90000)
//!       hdlr  ("vide")
//!       minf  vmhd, dinf/dref/url, stbl
//!         stbl: stsd(avc1(avcC, colr) | hvc1(hvcC, colr) | av01(av1C, colr)),
//!           stts, stss, stsc, stsz, stco | co64
//! ```
//!
//! Optional audio track (ADR-012), added with [`Mp4Writer::add_audio_track`]:
//!
//! ```text
//! trak #2: tkhd (track 2, volume 1.0) mdia: mdhd (timescale = sample rate)
//!          hdlr "soun" minf: smhd, dinf, stbl: stsd(mp4a + esds), stts, stsc,
//!          stsz, stco | co64 (no stss: every AAC frame is a sync sample)
//! ```
//!
//! The file is written in a single pass: samples go straight to the output and
//! `moov` (which needs the whole sample table) is appended by
//! [`Mp4Writer::finish`], which then patches the `mdat` size. Every video chunk
//! starts at a keyframe, so one chunk is one GOP. `co64` is used when chunk
//! offsets do not fit in 32 bits.
//!
//! Audio is interleaved at GOP granularity: audio samples are buffered and
//! written as one chunk just before the next video keyframe (and at `finish`),
//! so each video GOP is followed by the audio that covers the same time span
//! and the video chunks stay contiguous.
//!
//! Requirements on the input (ADR-008):
//! - decode order equals presentation order (no B-frames), so `ctts` is not
//!   written and `pts` must be non-decreasing;
//! - the first sample is a keyframe.
//!
//! Audio requirements: all tracks share one clock (ns). The timeline starts at
//! the first video sample, so audio samples must have `pts >= that instant`
//! and be written after the first video sample. The caller trims audio to the
//! clip window.

use std::io::{Seek, SeekFrom, Write};
use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};

use crate::annexb::{annexb_to_avcc, build_avcc};
use crate::av1::{build_av1c, temporal_unit_to_sample};
use crate::hevc::{annexb_to_hvcc, build_hvcc};

mod audio_track;
mod boxes;

use boxes::*;

/// Media timescale of the video track: 90 kHz.
const MEDIA_TIMESCALE: u32 = 90_000;
/// Track id of the video track (`tkhd`/`trak` order).
const VIDEO_TRACK_ID: u32 = 1;
/// Track id of the optional audio track.
const AUDIO_TRACK_ID: u32 = 2;
/// Largest sample rate representable in the 16.16 `samplerate` field of `mp4a`.
const MAX_AUDIO_SAMPLE_RATE: u32 = 65_535;
/// Movie timescale (`mvhd`/`tkhd`): milliseconds.
const MOVIE_TIMESCALE: u32 = 1_000;
/// Length of the `mdat` header written by [`Mp4Writer::new`] (`size == 1` + `largesize`).
const MDAT_HEADER_LEN: u64 = 16;
/// Unity transformation matrix (ISO/IEC 14496-12 §8.2.2.2).
const UNITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
/// ISO-639-2 "und" packed as in `mdhd`.
const LANGUAGE_UND: u16 = 0x55C4;

/// Per-sample table entry.
#[derive(Debug, Clone, Copy)]
struct SampleRecord {
    /// Size of the AVCC sample in bytes.
    size: u32,
    /// Decode time in media ticks, relative to the first sample.
    dts: i64,
    /// Packet duration in media ticks (used for the last sample).
    duration: i64,
    /// Random access point.
    sync: bool,
}

/// Per-chunk table entry.
#[derive(Debug, Clone, Copy)]
struct ChunkRecord {
    /// Absolute file offset of the first sample of the chunk.
    offset: u64,
    /// Number of samples in the chunk.
    samples: u32,
}

/// Configuration of the optional AAC audio track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackConfig {
    /// Sampling rate in Hz; also the media timescale of the track.
    pub sample_rate: u32,
    /// Channel count (1 or 2 for AAC-LC).
    pub channels: u16,
    /// AudioSpecificConfig (`esds` decoder specific info), e.g. `[0x11, 0x90]`.
    pub audio_specific_config: Vec<u8>,
    /// Average bitrate in bit/s, written to `esds` (0 = unknown).
    pub average_bitrate: u32,
}

/// Audio track state: samples are buffered until the next video GOP boundary.
struct AudioTrack {
    config: AudioTrackConfig,
    /// Samples already written, in decode order.
    samples: Vec<SampleRecord>,
    chunks: Vec<ChunkRecord>,
    /// Encoded frames waiting for the next GOP boundary.
    pending: Vec<u8>,
    pending_samples: Vec<SampleRecord>,
    last_pts: Option<i64>,
}

/// Streaming MP4 writer: one H.264 video track and an optional AAC track.
///
/// Create it with [`Mp4Writer::new`], optionally call
/// [`Mp4Writer::add_audio_track`], feed access units in decode order with
/// [`Mp4Writer::write_sample`] and audio frames with
/// [`Mp4Writer::write_audio_sample`], and call [`Mp4Writer::finish`] to append
/// the `moov` box. Dropping the writer without `finish` leaves an unplayable file.
pub struct Mp4Writer<W: Write + Seek> {
    out: W,
    width: u16,
    height: u16,
    codec: Codec,
    /// Payload of the codec configuration box (`avcC`, `hvcC` or `av1C`).
    codec_record: Vec<u8>,
    /// Absolute offset of the `mdat` box.
    mdat_pos: u64,
    /// Absolute offset of the next sample byte.
    data_pos: u64,
    first_pts: Option<i64>,
    last_pts: i64,
    samples: Vec<SampleRecord>,
    chunks: Vec<ChunkRecord>,
    audio: Option<AudioTrack>,
}

impl<W: Write + Seek> Mp4Writer<W> {
    /// Writes the `ftyp` and the `mdat` header and prepares the track.
    ///
    /// `codec_config` is the Annex-B SPS + PPS (`MF_MT_MPEG_SEQUENCE_HEADER`).
    /// H.264 shortcut for [`Mp4Writer::new_with_codec`].
    ///
    /// # Errors
    /// `Media` for invalid dimensions or a codec config without SPS/PPS;
    /// `Storage` if the output cannot be written.
    pub fn new(
        out: W,
        width: u32,
        height: u32,
        codec_config: &[u8],
    ) -> Result<Self, OtomachiError> {
        Self::new_with_codec(out, width, height, Codec::H264, codec_config)
    }

    /// Like [`Mp4Writer::new`] for any supported codec. `codec_config` is:
    /// H.264 SPS+PPS and HEVC VPS+SPS+PPS (Annex-B), or the AV1 sequence
    /// header OBU. Samples passed to [`Mp4Writer::write_sample`] are in the
    /// encoder format of that codec (Annex-B / AV1 temporal unit).
    ///
    /// # Errors
    /// `Media` for invalid dimensions or an invalid codec config;
    /// `Storage` if the output cannot be written.
    pub fn new_with_codec(
        mut out: W,
        width: u32,
        height: u32,
        codec: Codec,
        codec_config: &[u8],
    ) -> Result<Self, OtomachiError> {
        let width = dimension(width, "width")?;
        let height = dimension(height, "height")?;
        let codec_record = match codec {
            Codec::H264 => build_avcc(codec_config)?,
            Codec::Hevc => build_hvcc(codec_config)?,
            Codec::Av1 => build_av1c(codec_config)?,
        };

        let ftyp = ftyp_box(codec);
        out.write_all(&ftyp).map_err(io_err)?;
        let mdat_pos = u64::try_from(ftyp.len()).unwrap_or(0);
        // Size is patched in `finish`, once the payload length is known.
        out.write_all(&[0, 0, 0, 1, b'm', b'd', b'a', b't', 0, 0, 0, 0, 0, 0, 0, 0])
            .map_err(io_err)?;

        Ok(Self {
            out,
            width,
            height,
            codec,
            codec_record,
            mdat_pos,
            data_pos: mdat_pos + MDAT_HEADER_LEN,
            first_pts: None,
            last_pts: 0,
            samples: Vec::new(),
            chunks: Vec::new(),
            audio: None,
        })
    }

    /// Number of video samples written so far.
    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Number of audio samples written so far (0 without an audio track).
    #[must_use]
    pub fn audio_sample_count(&self) -> usize {
        self.audio.as_ref().map_or(0, |a| a.samples.len())
    }

    /// Appends one access unit (Annex-B for H.264/HEVC, a temporal unit for AV1).
    ///
    /// Parameter sets and delimiters are stripped (they live in the codec
    /// record); the rest is stored length-prefixed (AV1: OBUs with sizes).
    /// `pts_ns` is in nanoseconds (ADR-008) and is rebased so the first sample
    /// starts at 0.
    ///
    /// # Errors
    /// `Media` if the first sample is not a keyframe, `pts_ns` goes backwards,
    /// or the access unit is not valid Annex-B; `Storage` on write failure.
    pub fn write_sample(
        &mut self,
        access_unit: &[u8],
        pts_ns: i64,
        duration: Duration,
        is_keyframe: bool,
    ) -> Result<(), OtomachiError> {
        if self.samples.is_empty() && !is_keyframe {
            return Err(OtomachiError::Media(
                "first MP4 sample must be a keyframe".into(),
            ));
        }
        if self.first_pts.is_some() && pts_ns < self.last_pts {
            return Err(OtomachiError::Media(format!(
                "non-monotonic pts: {pts_ns} after {}",
                self.last_pts
            )));
        }

        let avcc = match self.codec {
            Codec::H264 => annexb_to_avcc(access_unit)?,
            Codec::Hevc => annexb_to_hvcc(access_unit)?,
            Codec::Av1 => temporal_unit_to_sample(access_unit)?,
        };
        let size = u32::try_from(avcc.len())
            .map_err(|_| OtomachiError::Media("sample too large".into()))?;
        let first = *self.first_pts.get_or_insert(pts_ns);
        let dts = nanos_to_ticks(i128::from(pts_ns) - i128::from(first));
        let duration =
            nanos_to_ticks(i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX)).max(1);

        // A new GOP closes the audio that precedes it: write that audio now, so
        // the previous video GOP and its audio sit side by side in the file.
        if is_keyframe && !self.samples.is_empty() {
            self.flush_audio()?;
        }
        self.out.write_all(&avcc).map_err(io_err)?;
        if is_keyframe || self.chunks.is_empty() {
            self.chunks.push(ChunkRecord {
                offset: self.data_pos,
                samples: 0,
            });
        }
        if let Some(chunk) = self.chunks.last_mut() {
            chunk.samples += 1;
        }
        self.data_pos += u64::from(size);
        self.samples.push(SampleRecord {
            size,
            dts,
            duration,
            sync: is_keyframe,
        });
        self.last_pts = pts_ns;
        Ok(())
    }

    /// Appends the `moov` box, patches the `mdat` size, flushes and returns
    /// the output.
    ///
    /// # Errors
    /// `Media` if no sample was written or the movie exceeds 4 GiB of metadata;
    /// `Storage` on write failure.
    pub fn finish(mut self) -> Result<W, OtomachiError> {
        if self.samples.is_empty() {
            return Err(OtomachiError::Media(
                "cannot finish an MP4 without samples".into(),
            ));
        }

        self.flush_audio()?;
        let deltas = sample_deltas(&self.samples);
        let total_ticks: u64 = deltas.iter().map(|&d| u64::from(d)).sum();
        let moov = self.build_moov(&deltas, total_ticks)?;

        let mdat_len = self.data_pos - self.mdat_pos;
        self.out.write_all(&moov).map_err(io_err)?;
        self.out
            .seek(SeekFrom::Start(self.mdat_pos + 8))
            .map_err(io_err)?;
        self.out
            .write_all(&mdat_len.to_be_bytes())
            .map_err(io_err)?;
        self.out.seek(SeekFrom::End(0)).map_err(io_err)?;
        self.out.flush().map_err(io_err)?;
        Ok(self.out)
    }

    fn build_moov(&self, deltas: &[u32], total_ticks: u64) -> Result<Vec<u8>, OtomachiError> {
        let video_ms = ticks_to_ms(total_ticks, MEDIA_TIMESCALE);
        let media_duration = u32::try_from(total_ticks).unwrap_or(u32::MAX);

        let video_stbl = sample_table(
            stsd_box(self.codec, &self.codec_record, self.width, self.height),
            &self.samples,
            deltas,
            &self.chunks,
            true,
        );
        let video_mdia = boxed(
            b"mdia",
            &[
                mdhd_box(MEDIA_TIMESCALE, media_duration),
                hdlr_box(b"vide", "VideoHandler"),
                minf_box(vmhd_box(), &video_stbl),
            ]
            .concat(),
        );
        let video_trak = boxed(
            b"trak",
            &[
                tkhd_box(VIDEO_TRACK_ID, video_ms, self.width, self.height, 0),
                video_mdia,
            ]
            .concat(),
        );

        let mut traks = video_trak;
        let mut movie_ms = video_ms;
        let mut next_track_id = VIDEO_TRACK_ID + 1;
        if let Some(audio) = &self.audio {
            let rate = audio.config.sample_rate;
            let audio_deltas = sample_deltas(&audio.samples);
            let audio_ticks: u64 = audio_deltas.iter().map(|&d| u64::from(d)).sum();
            let audio_ms = ticks_to_ms(audio_ticks, rate);
            let audio_stbl = sample_table(
                stsd_audio_box(&audio.config),
                &audio.samples,
                &audio_deltas,
                &audio.chunks,
                false,
            );
            let audio_mdia = boxed(
                b"mdia",
                &[
                    mdhd_box(rate, u32::try_from(audio_ticks).unwrap_or(u32::MAX)),
                    hdlr_box(b"soun", "SoundHandler"),
                    minf_box(smhd_box(), &audio_stbl),
                ]
                .concat(),
            );
            traks.extend(boxed(
                b"trak",
                &[tkhd_box(AUDIO_TRACK_ID, audio_ms, 0, 0, 0x0100), audio_mdia].concat(),
            ));
            movie_ms = movie_ms.max(audio_ms);
            next_track_id = AUDIO_TRACK_ID + 1;
        }

        let moov = boxed(
            b"moov",
            &[mvhd_box(movie_ms, next_track_id), traks].concat(),
        );
        if u32::try_from(moov.len()).is_err() {
            return Err(OtomachiError::Media("movie metadata exceeds 4 GiB".into()));
        }
        Ok(moov)
    }
}

#[cfg(test)]
mod tests;

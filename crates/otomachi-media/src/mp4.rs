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
//!         stbl: stsd(avc1(avcC) | hvc1(hvcC) | av01(av1C)), stts, stss, stsc, stsz, stco | co64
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
//! Pre-roll: [`Mp4Writer::set_preroll`] declares that the first `preroll` of
//! the media is lead-in (the GOP before the requested start). Each track then
//! gets `edts/elst` skipping it, and `mvhd`/`tkhd` carry the presented length.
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
    /// Lead-in hidden by an edit list in every track (0 = no `edts`).
    preroll_ns: i64,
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
            preroll_ns: 0,
        })
    }

    /// Hides the first `preroll` of every track with an edit list, so players
    /// start (and measure the length) at the requested instant while the
    /// decoder still gets the keyframe before it.
    pub fn set_preroll(&mut self, preroll: Duration) {
        self.preroll_ns = i64::try_from(preroll.as_nanos()).unwrap_or(i64::MAX);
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

    /// Adds the AAC audio track. Must be called before the first video sample.
    ///
    /// # Errors
    /// `Media` if a track was already added, video samples were already
    /// written, the sample rate is outside `1..=65535`, the channel count is
    /// 0, or the AudioSpecificConfig is empty.
    pub fn add_audio_track(&mut self, config: AudioTrackConfig) -> Result<(), OtomachiError> {
        if self.audio.is_some() {
            return Err(OtomachiError::Media("audio track already added".into()));
        }
        if !self.samples.is_empty() {
            return Err(OtomachiError::Media(
                "audio track must be added before the first video sample".into(),
            ));
        }
        if config.sample_rate == 0 || config.sample_rate > MAX_AUDIO_SAMPLE_RATE {
            return Err(OtomachiError::Media(format!(
                "invalid MP4 audio sample rate: {}",
                config.sample_rate
            )));
        }
        if config.channels == 0 {
            return Err(OtomachiError::Media(
                "audio needs at least one channel".into(),
            ));
        }
        if config.audio_specific_config.is_empty() {
            return Err(OtomachiError::Media("empty AudioSpecificConfig".into()));
        }
        self.audio = Some(AudioTrack {
            config,
            samples: Vec::new(),
            chunks: Vec::new(),
            pending: Vec::new(),
            pending_samples: Vec::new(),
            last_pts: None,
        });
        Ok(())
    }

    /// Appends one raw AAC frame to the audio track.
    ///
    /// Frames are buffered and written at the next video GOP boundary, so they
    /// must be fed in time order relative to the video (the caller merges both
    /// streams by pts).
    ///
    /// # Errors
    /// `Media` if there is no audio track, no video sample was written yet,
    /// `pts_ns` precedes the video timeline start or goes backwards, or the
    /// frame is empty.
    pub fn write_audio_sample(
        &mut self,
        frame: &[u8],
        pts_ns: i64,
        duration: Duration,
    ) -> Result<(), OtomachiError> {
        let origin = self.first_pts.ok_or_else(|| {
            OtomachiError::Media("audio sample before the first video sample".into())
        })?;
        let audio = self
            .audio
            .as_mut()
            .ok_or_else(|| OtomachiError::Media("no audio track in this MP4".into()))?;
        if frame.is_empty() {
            return Err(OtomachiError::Media("empty audio frame".into()));
        }
        if pts_ns < origin {
            return Err(OtomachiError::Media(format!(
                "audio pts {pts_ns} precedes the video start {origin}"
            )));
        }
        if let Some(last) = audio.last_pts.filter(|&last| pts_ns < last) {
            return Err(OtomachiError::Media(format!(
                "non-monotonic audio pts: {pts_ns} after {last}"
            )));
        }
        let size = u32::try_from(frame.len())
            .map_err(|_| OtomachiError::Media("audio frame too large".into()))?;
        let rate = audio.config.sample_rate;
        let dts = nanos_to_ticks_at(i128::from(pts_ns) - i128::from(origin), rate);
        let duration = nanos_to_ticks_at(
            i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX),
            rate,
        )
        .max(1);

        audio.pending.extend_from_slice(frame);
        audio.pending_samples.push(SampleRecord {
            size,
            dts,
            duration,
            sync: true,
        });
        audio.last_pts = Some(pts_ns);
        Ok(())
    }

    /// Writes the buffered audio frames as one chunk. Called before each video
    /// keyframe after the first and by `finish`.
    fn flush_audio(&mut self) -> Result<(), OtomachiError> {
        let Some(audio) = self.audio.as_mut() else {
            return Ok(());
        };
        if audio.pending_samples.is_empty() {
            return Ok(());
        }
        let bytes = std::mem::take(&mut audio.pending);
        self.out.write_all(&bytes).map_err(io_err)?;
        audio.chunks.push(ChunkRecord {
            offset: self.data_pos,
            samples: count_u32(audio.pending_samples.len()),
        });
        self.data_pos += bytes.len() as u64;
        audio.samples.append(&mut audio.pending_samples);
        Ok(())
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
        let preroll = self.preroll_ns > 0;
        let video_skip = nanos_to_ticks(i128::from(self.preroll_ns.max(0))).max(0) as u64;
        let video_ms = ticks_to_ms(total_ticks.saturating_sub(video_skip), MEDIA_TIMESCALE);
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
                edts_box(preroll, video_ms, video_skip),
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
            let audio_skip =
                nanos_to_ticks_at(i128::from(self.preroll_ns.max(0)), rate).max(0) as u64;
            let audio_ms = ticks_to_ms(audio_ticks.saturating_sub(audio_skip), rate);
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
                &[
                    tkhd_box(AUDIO_TRACK_ID, audio_ms, 0, 0, 0x0100),
                    edts_box(preroll, audio_ms, audio_skip),
                    audio_mdia,
                ]
                .concat(),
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

/// Decode-time deltas per sample. Uses dts differences, so the timeline matches
/// the capture timing; the last sample (and any zero delta) uses its packet
/// duration.
///
/// Every delta is at least 1 tick: samples whose rounded dts would not advance
/// (equal pts, or pts closer than one tick) are pushed one tick forward so the
/// stored dts stay strictly increasing.
fn sample_deltas(samples: &[SampleRecord]) -> Vec<u32> {
    let mut deltas = Vec::with_capacity(samples.len());
    // Strictly increasing dts actually stored in the file.
    let mut cur = 0i64;
    for (i, s) in samples.iter().enumerate() {
        let delta = match samples.get(i + 1) {
            Some(next) => {
                // Next stored dts: its nominal dts, but always after `cur`.
                let next_dts = next.dts.max(cur + 1);
                // Nominal gaps keep the timeline aligned with pts; only
                // collisions are nudged.
                let d = next_dts - cur;
                if d > 0 { d } else { 1 }
            }
            None => s.duration.max(1),
        };
        cur += delta;
        deltas.push(u32::try_from(delta).unwrap_or(u32::MAX));
    }
    deltas
}

fn ticks_to_ms(ticks: u64, timescale: u32) -> u32 {
    u32::try_from(ticks * u64::from(MOVIE_TIMESCALE) / u64::from(timescale.max(1)))
        .unwrap_or(u32::MAX)
}

fn io_err(error: std::io::Error) -> OtomachiError {
    OtomachiError::Storage(format!("MP4 write failed: {error}"))
}

fn dimension(value: u32, what: &str) -> Result<u16, OtomachiError> {
    u16::try_from(value)
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| OtomachiError::Media(format!("invalid MP4 {what}: {value}")))
}

/// Converts nanoseconds to media ticks of the video track (90 kHz).
fn nanos_to_ticks(nanos: i128) -> i64 {
    nanos_to_ticks_at(nanos, MEDIA_TIMESCALE)
}

/// Converts nanoseconds to ticks of `timescale`, rounding to nearest.
fn nanos_to_ticks_at(nanos: i128, timescale: u32) -> i64 {
    let scaled = nanos
        .saturating_mul(i128::from(timescale))
        .saturating_add(500_000_000);
    i64::try_from(scaled / 1_000_000_000).unwrap_or(i64::MAX)
}

fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Plain box: `u32 size | fourcc | body`.
fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// Full box: plain box whose body starts with `u8 version | u24 flags`.
fn full_box(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(body.len() + 4);
    content.push(version);
    content.extend_from_slice(&flags.to_be_bytes()[1..]);
    content.extend_from_slice(body);
    boxed(kind, &content)
}

fn push_u32s(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn ftyp_box(codec: Codec) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"isom");
    body.extend_from_slice(&0x200u32.to_be_bytes());
    let (sample_entry, _) = sample_entry_boxes(codec);
    for brand in [b"isom", b"iso2", sample_entry, b"mp41"] {
        body.extend_from_slice(brand);
    }
    boxed(b"ftyp", &body)
}

/// `mvhd`. `next_track_id` is 2 for video only, 3 with an audio track.
fn mvhd_box(duration_ms: u32, next_track_id: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
    b.extend_from_slice(&duration_ms.to_be_bytes());
    b.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    b.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    b.extend_from_slice(&[0; 10]); // reserved
    push_u32s(&mut b, &UNITY_MATRIX);
    b.extend_from_slice(&[0; 24]); // pre_defined
    b.extend_from_slice(&next_track_id.to_be_bytes());
    full_box(b"mvhd", 0, 0, &b)
}

/// `tkhd`. `volume` is 0 for video and 0x0100 (1.0) for audio.
fn tkhd_box(track_id: u32, duration_ms: u32, width: u16, height: u16, volume: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&track_id.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes()); // reserved
    b.extend_from_slice(&duration_ms.to_be_bytes());
    b.extend_from_slice(&[0; 8]); // reserved
    b.extend_from_slice(&0u16.to_be_bytes()); // layer
    b.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    b.extend_from_slice(&volume.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes()); // reserved
    push_u32s(&mut b, &UNITY_MATRIX);
    b.extend_from_slice(&(u32::from(width) << 16).to_be_bytes());
    b.extend_from_slice(&(u32::from(height) << 16).to_be_bytes());
    // flags: track_enabled | track_in_movie
    full_box(b"tkhd", 0, 0x0000_0003, &b)
}

/// `edts/elst` with one edit: skip `media_time` ticks of the track and play
/// `duration_ms` (movie timescale). Empty when there is no pre-roll.
fn edts_box(enabled: bool, duration_ms: u32, media_time: u64) -> Vec<u8> {
    if !enabled {
        return Vec::new();
    }
    let mut b = 1u32.to_be_bytes().to_vec(); // entry_count
    b.extend_from_slice(&duration_ms.to_be_bytes());
    b.extend_from_slice(&u32::try_from(media_time).unwrap_or(u32::MAX).to_be_bytes());
    b.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // media_rate 1.0
    boxed(b"edts", &full_box(b"elst", 0, 0, &b))
}

/// `mdhd` with the given media timescale.
fn mdhd_box(timescale: u32, duration: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&timescale.to_be_bytes());
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&LANGUAGE_UND.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    full_box(b"mdhd", 0, 0, &b)
}

/// `hdlr` for `handler` ("vide" or "soun") with a NUL-terminated name.
fn hdlr_box(handler: &[u8; 4], name: &str) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    b.extend_from_slice(handler);
    b.extend_from_slice(&[0; 12]); // reserved
    b.extend_from_slice(name.as_bytes());
    b.push(0);
    full_box(b"hdlr", 0, 0, &b)
}

/// `vmhd`: graphicsmode (u16) + opcolor (3 x u16); flags = 1.
fn vmhd_box() -> Vec<u8> {
    full_box(b"vmhd", 0, 1, &[0; 8])
}

/// `smhd`: balance (i16) + reserved (u16).
fn smhd_box() -> Vec<u8> {
    full_box(b"smhd", 0, 0, &[0; 4])
}

/// `minf` with a media header (`vmhd` or `smhd`), a self-contained `dinf` and `stbl`.
fn minf_box(media_header: Vec<u8>, stbl: &[u8]) -> Vec<u8> {
    // dinf/dref with one self-contained "url " entry (flags = 1).
    let url = full_box(b"url ", 0, 1, &[]);
    let mut dref_body = 1u32.to_be_bytes().to_vec();
    dref_body.extend_from_slice(&url);
    let dinf = boxed(b"dinf", &full_box(b"dref", 0, 0, &dref_body));
    boxed(b"minf", &[media_header, dinf, stbl.to_vec()].concat())
}

/// `stbl` from its sample description and the per-sample tables. `sync` adds
/// `stss` (video: only keyframes are sync samples; audio omits it).
fn sample_table(
    stsd: Vec<u8>,
    samples: &[SampleRecord],
    deltas: &[u32],
    chunks: &[ChunkRecord],
    sync: bool,
) -> Vec<u8> {
    let stts = stts_box(deltas);
    let stsc = stsc_box(chunks);
    let stsz = stsz_box(samples);
    let stco = chunk_offset_box(chunks);
    let mut parts = vec![stsd, stts];
    if sync {
        parts.push(stss_box(samples));
    }
    parts.extend([stsc, stsz, stco]);
    boxed(b"stbl", &parts.concat())
}

/// MPEG-4 descriptor: tag, expandable length (7 bits per byte), body.
fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut len = body.len();
    let mut size = vec![(len & 0x7f) as u8];
    len >>= 7;
    while len > 0 {
        size.push((len & 0x7f) as u8 | 0x80);
        len >>= 7;
    }
    size.reverse();
    let mut out = vec![tag];
    out.extend_from_slice(&size);
    out.extend_from_slice(body);
    out
}

/// `esds` (ISO/IEC 14496-1): ES descriptor with an MPEG-4 audio decoder config
/// (object type 0x40, stream type audio) carrying the AudioSpecificConfig.
fn esds_box(config: &AudioTrackConfig) -> Vec<u8> {
    let mut decoder = vec![0x40, 0x15]; // Audio ISO/IEC 14496-3; streamType 5 << 2 | reserved 1
    decoder.extend_from_slice(&[0, 0, 0]); // bufferSizeDB
    decoder.extend_from_slice(&config.average_bitrate.to_be_bytes()); // maxBitrate
    decoder.extend_from_slice(&config.average_bitrate.to_be_bytes()); // avgBitrate
    decoder.extend_from_slice(&descriptor(0x05, &config.audio_specific_config));
    let mut es = vec![0, 0, 0]; // ES_ID 0, flags 0
    es.extend_from_slice(&descriptor(0x04, &decoder));
    es.extend_from_slice(&descriptor(0x06, &[0x02])); // SLConfig: predefined MP4
    full_box(b"esds", 0, 0, &descriptor(0x03, &es))
}

/// `stsd` with one `mp4a` AudioSampleEntry (ISO/IEC 14496-12 §12.2.3).
fn stsd_audio_box(config: &AudioTrackConfig) -> Vec<u8> {
    // 28 bytes before the child boxes.
    let mut mp4a = vec![0u8; 6]; // reserved
    mp4a.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    mp4a.extend_from_slice(&[0; 8]); // reserved
    mp4a.extend_from_slice(&config.channels.to_be_bytes());
    mp4a.extend_from_slice(&16u16.to_be_bytes()); // samplesize
    mp4a.extend_from_slice(&[0; 4]); // pre_defined + reserved
    mp4a.extend_from_slice(&(config.sample_rate << 16).to_be_bytes()); // 16.16 samplerate
    mp4a.extend_from_slice(&esds_box(config));

    let mut body = 1u32.to_be_bytes().to_vec(); // entry_count
    body.extend_from_slice(&boxed(b"mp4a", &mp4a));
    full_box(b"stsd", 0, 0, &body)
}

/// Four-character codes of the sample entry and its configuration box.
fn sample_entry_boxes(codec: Codec) -> (&'static [u8; 4], &'static [u8; 4]) {
    match codec {
        Codec::H264 => (b"avc1", b"avcC"),
        Codec::Hevc => (b"hvc1", b"hvcC"),
        Codec::Av1 => (b"av01", b"av1C"),
    }
}

fn stsd_box(codec: Codec, config_record: &[u8], width: u16, height: u16) -> Vec<u8> {
    let (entry_type, config_type) = sample_entry_boxes(codec);
    // VisualSampleEntry (ISO/IEC 14496-12 §12.1.3), 78 bytes before child boxes.
    let mut avc1 = vec![0u8; 6]; // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    avc1.extend_from_slice(&[0; 16]); // pre_defined + reserved
    avc1.extend_from_slice(&width.to_be_bytes());
    avc1.extend_from_slice(&height.to_be_bytes());
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72 dpi
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72 dpi
    avc1.extend_from_slice(&0u32.to_be_bytes()); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    avc1.extend_from_slice(&[0; 32]); // compressorname
    avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth
    avc1.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined
    avc1.extend_from_slice(&boxed(config_type, config_record));

    let mut body = 1u32.to_be_bytes().to_vec(); // entry_count
    body.extend_from_slice(&boxed(entry_type, &avc1));
    full_box(b"stsd", 0, 0, &body)
}

fn stts_box(deltas: &[u32]) -> Vec<u8> {
    // Run-length encoded (sample_count, sample_delta).
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &delta in deltas {
        match runs.last_mut() {
            Some((count, value)) if *value == delta => *count += 1,
            _ => runs.push((1, delta)),
        }
    }
    let mut body = count_u32(runs.len()).to_be_bytes().to_vec();
    for (count, delta) in runs {
        body.extend_from_slice(&count.to_be_bytes());
        body.extend_from_slice(&delta.to_be_bytes());
    }
    full_box(b"stts", 0, 0, &body)
}

fn stss_box(samples: &[SampleRecord]) -> Vec<u8> {
    // 1-based numbers of the sync samples.
    let syncs: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.sync)
        .map(|(i, _)| count_u32(i + 1))
        .collect();
    let mut body = count_u32(syncs.len()).to_be_bytes().to_vec();
    push_u32s(&mut body, &syncs);
    full_box(b"stss", 0, 0, &body)
}

fn stsc_box(chunks: &[ChunkRecord]) -> Vec<u8> {
    // Run-length encoded (first_chunk, samples_per_chunk, sample_description_index).
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        if runs
            .last()
            .is_none_or(|(_, per_chunk)| *per_chunk != chunk.samples)
        {
            runs.push((count_u32(i + 1), chunk.samples));
        }
    }
    let mut body = count_u32(runs.len()).to_be_bytes().to_vec();
    for (first_chunk, per_chunk) in runs {
        body.extend_from_slice(&first_chunk.to_be_bytes());
        body.extend_from_slice(&per_chunk.to_be_bytes());
        body.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    }
    full_box(b"stsc", 0, 0, &body)
}

fn stsz_box(samples: &[SampleRecord]) -> Vec<u8> {
    let mut body = 0u32.to_be_bytes().to_vec(); // sample_size: 0 = per-sample table
    body.extend_from_slice(&count_u32(samples.len()).to_be_bytes());
    for sample in samples {
        body.extend_from_slice(&sample.size.to_be_bytes());
    }
    full_box(b"stsz", 0, 0, &body)
}

/// `stco` when every chunk offset fits in 32 bits, `co64` otherwise.
fn chunk_offset_box(chunks: &[ChunkRecord]) -> Vec<u8> {
    let last_offset = chunks.last().map_or(0, |c| c.offset);
    let mut body = count_u32(chunks.len()).to_be_bytes().to_vec();
    if last_offset <= u64::from(u32::MAX) {
        for chunk in chunks {
            // Checked: every offset is <= last_offset <= u32::MAX.
            body.extend_from_slice(&u32::try_from(chunk.offset).unwrap_or(0).to_be_bytes());
        }
        full_box(b"stco", 0, 0, &body)
    } else {
        for chunk in chunks {
            body.extend_from_slice(&chunk.offset.to_be_bytes());
        }
        full_box(b"co64", 0, 0, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SPS: [u8; 8] = [0x67, 0x4D, 0x40, 0x1E, 0x9A, 0x66, 0x02, 0x80];
    const PPS: [u8; 4] = [0x68, 0xEE, 0x3C, 0x80];
    /// IDR NAL unit (header byte included, no start code).
    const IDR_NAL: [u8; 7] = [0x65, 1, 2, 3, 4, 5, 6];
    const FRAME_NS: i64 = 33_333_333;

    fn codec_config() -> Vec<u8> {
        let mut c = vec![0, 0, 0, 1];
        c.extend_from_slice(&SPS);
        c.extend_from_slice(&[0, 0, 0, 1]);
        c.extend_from_slice(&PPS);
        c
    }

    /// Splits a sequence of ISO boxes into (fourcc, payload) pairs. Asserts the
    /// sizes tile the buffer exactly.
    fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            assert!(pos + 8 <= data.len(), "truncated box header at {pos}");
            let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
            let (header, total) = if size == 1 {
                let large = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap());
                (16, large as usize)
            } else {
                (8, size)
            };
            assert!(total >= header, "box {kind:?} too small");
            assert!(pos + total <= data.len(), "box {kind:?} overflows file");
            out.push((kind, &data[pos + header..pos + total]));
            pos += total;
        }
        out
    }

    fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
        boxes(data)
            .into_iter()
            .find(|(k, _)| k == kind)
            .unwrap_or_else(|| panic!("box {kind:?} not found"))
            .1
    }

    fn names(data: &[u8]) -> Vec<String> {
        boxes(data)
            .into_iter()
            .map(|(k, _)| String::from_utf8_lossy(&k).into_owned())
            .collect()
    }

    fn u32_at(data: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
    }

    /// Annex-B access unit: keyframes carry AUD + SPS + PPS + IDR (the first
    /// three must be stripped); other frames are a single non-IDR slice.
    fn sample_au(i: usize, keyframe: bool) -> Vec<u8> {
        if keyframe {
            let mut au = vec![0, 0, 0, 1, 0x09, 0xF0]; // AUD
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(&SPS);
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(&PPS);
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(&IDR_NAL);
            au
        } else {
            vec![0, 0, 0, 1, 0x41, 9, 8, 7, 6, i as u8]
        }
    }

    fn write_gop(frames: usize) -> Vec<u8> {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        for i in 0..frames {
            let pts = i as i64 * FRAME_NS;
            w.write_sample(
                &sample_au(i, i == 0),
                pts,
                Duration::from_nanos(FRAME_NS as u64),
                i == 0,
            )
            .unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn top_level_boxes_are_ftyp_mdat_moov_and_tile_the_file() {
        let bytes = write_gop(3);
        assert_eq!(names(&bytes), ["ftyp", "mdat", "moov"]);

        let top = boxes(&bytes);
        let ftyp = top[0].1;
        assert_eq!(&ftyp[..4], b"isom");
        assert!(ftyp.windows(4).any(|w| w == b"avc1"));

        // mdat payload = AVCC samples only: the IDR without AUD/SPS/PPS
        // (4 + 7 bytes), then two P frames (4 + 6 bytes each).
        let idr_avcc = [0, 0, 0, 7, 0x65, 1, 2, 3, 4, 5, 6];
        let mdat = top[1].1;
        assert_eq!(&mdat[..11], &idr_avcc);
        assert_eq!(mdat.len(), 11 + 2 * 10);
    }

    #[test]
    fn moov_tree_has_expected_children_in_order() {
        let bytes = write_gop(4);
        let moov = child(&bytes, b"moov");
        assert_eq!(names(moov), ["mvhd", "trak"]);
        let trak = child(moov, b"trak");
        assert_eq!(names(trak), ["tkhd", "mdia"]);
        let mdia = child(trak, b"mdia");
        assert_eq!(names(mdia), ["mdhd", "hdlr", "minf"]);
        let minf = child(mdia, b"minf");
        assert_eq!(names(minf), ["vmhd", "dinf", "stbl"]);
        let stbl = child(minf, b"stbl");
        assert_eq!(
            names(stbl),
            ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
        );

        let hdlr = child(mdia, b"hdlr");
        assert_eq!(&hdlr[4..8], &[0, 0, 0, 0]);
        assert_eq!(&hdlr[8..12], b"vide");

        let stsd = child(stbl, b"stsd");
        let avc1 = boxes(&stsd[8..]).remove(0);
        assert_eq!(&avc1.0, b"avc1");
        // width/height sit after 6 reserved + 2 data_reference_index + 16 pre_defined.
        assert_eq!(u16::from_be_bytes([avc1.1[24], avc1.1[25]]), 640);
        assert_eq!(u16::from_be_bytes([avc1.1[26], avc1.1[27]]), 360);
        let avcc = child(&avc1.1[78..], b"avcC");
        assert_eq!(&avcc[..4], &[1, 0x4D, 0x40, 0x1E]);
        assert_eq!(avcc[4], 0xFF);
        assert_eq!(avcc[5], 0xE1);
    }

    #[test]
    fn sample_table_counts_sizes_and_sync_samples() {
        let bytes = write_gop(4);
        let stbl = child(
            child(
                child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                b"minf",
            ),
            b"stbl",
        );

        // stsz: version/flags, sample_size=0, sample_count, then sizes.
        let stsz = child(stbl, b"stsz");
        assert_eq!(u32_at(stsz, 4), 0);
        assert_eq!(u32_at(stsz, 8), 4);
        assert_eq!(u32_at(stsz, 12), 11);
        assert_eq!(u32_at(stsz, 16), 10);
        assert_eq!(u32_at(stsz, 20), 10);
        assert_eq!(u32_at(stsz, 24), 10);

        // stss: only the first (IDR) sample is a sync sample.
        let stss = child(stbl, b"stss");
        assert_eq!(u32_at(stss, 4), 1);
        assert_eq!(u32_at(stss, 8), 1);

        // stco: one chunk, starting right after ftyp (32) + mdat header (16).
        let stco = child(stbl, b"stco");
        assert_eq!(u32_at(stco, 4), 1);
        assert_eq!(u32_at(stco, 8), 48);
    }

    #[test]
    fn timing_follows_pts_and_rebases_to_zero() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        // Start at a non-zero pts: the file timeline must still begin at 0.
        let base = 5_000_000_000i64;
        for i in 0..3 {
            w.write_sample(
                &sample_au(i, i == 0),
                base + i as i64 * FRAME_NS,
                Duration::from_nanos(FRAME_NS as u64),
                i == 0,
            )
            .unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        let mdhd = child(
            child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
            b"mdhd",
        );
        assert_eq!(u32_at(mdhd, 12), MEDIA_TIMESCALE);
        // 3 frames x 3000 ticks at 90 kHz (33.333 ms each).
        assert_eq!(u32_at(mdhd, 16), 9000);

        let stts = child(
            child(
                child(
                    child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                    b"minf",
                ),
                b"stbl",
            ),
            b"stts",
        );
        assert_eq!(u32_at(stts, 4), 1); // one run
        assert_eq!(u32_at(stts, 8), 3); // three samples
        assert_eq!(u32_at(stts, 12), 3000); // 3000 ticks each
    }

    #[test]
    fn variable_frame_gaps_are_reflected_in_stts() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        let pts = [0i64, 33_333_333, 100_000_000];
        for (i, p) in pts.iter().enumerate() {
            w.write_sample(
                &sample_au(i, i == 0),
                *p,
                Duration::from_nanos(33_333_333),
                i == 0,
            )
            .unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        let stts = child(
            child(
                child(
                    child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                    b"minf",
                ),
                b"stbl",
            ),
            b"stts",
        );
        // deltas: 3000, 6000 (gap), 3000 (last, packet duration).
        assert_eq!(u32_at(stts, 4), 3);
        assert_eq!((u32_at(stts, 8), u32_at(stts, 12)), (1, 3000));
        assert_eq!((u32_at(stts, 16), u32_at(stts, 20)), (1, 6000));
        assert_eq!((u32_at(stts, 24), u32_at(stts, 28)), (1, 3000));
    }

    #[test]
    fn colliding_pts_still_give_strictly_positive_stts_deltas() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        // Equal pts, then pts less than one 90 kHz tick (11.1 us) apart.
        let pts = [0i64, 0, 3_000, 33_333_333, 33_333_333, 66_666_666];
        for (i, p) in pts.iter().enumerate() {
            w.write_sample(
                &sample_au(i, i == 0),
                *p,
                Duration::from_nanos(FRAME_NS as u64),
                i == 0,
            )
            .unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        let stts = child(
            child(
                child(
                    child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                    b"minf",
                ),
                b"stbl",
            ),
            b"stts",
        );
        let runs = u32_at(stts, 4) as usize;
        let mut deltas = Vec::new();
        for r in 0..runs {
            let (count, delta) = (u32_at(stts, 8 + r * 8), u32_at(stts, 12 + r * 8));
            deltas.extend(std::iter::repeat_n(delta, count as usize));
        }
        assert_eq!(deltas.len(), pts.len());
        assert!(deltas.iter().all(|&d| d >= 1), "deltas: {deltas:?}");
        // Every later sample keeps its nominal dts when it is already ahead.
        let dts: Vec<u32> = deltas
            .iter()
            .scan(0, |acc, d| {
                let cur = *acc;
                *acc += d;
                Some(cur)
            })
            .collect();
        assert!(dts.windows(2).all(|w| w[0] < w[1]), "dts: {dts:?}");
        assert_eq!(dts[3], 3000);
    }

    #[test]
    fn chunks_start_at_keyframes() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        for i in 0..5 {
            let key = i == 0 || i == 3;
            w.write_sample(
                &sample_au(i, key),
                i as i64 * FRAME_NS,
                Duration::from_nanos(FRAME_NS as u64),
                key,
            )
            .unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        let stbl = child(
            child(
                child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                b"minf",
            ),
            b"stbl",
        );
        let stsc = child(stbl, b"stsc");
        // Two chunks: [3 samples], [2 samples] -> two runs.
        assert_eq!(u32_at(stsc, 4), 2);
        assert_eq!(&stsc[8..20], &[0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 1]);
        assert_eq!(&stsc[20..32], &[0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1]);
        let stss = child(stbl, b"stss");
        assert_eq!(u32_at(stss, 4), 2);
        assert_eq!((u32_at(stss, 8), u32_at(stss, 12)), (1, 4));
        assert_eq!(
            names(stbl),
            ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
        );
    }

    #[test]
    fn mdat_largesize_matches_payload() {
        let bytes = write_gop(3);
        let mdat_pos = 32;
        let large = u64::from_be_bytes(bytes[mdat_pos + 8..mdat_pos + 16].try_into().unwrap());
        let top = boxes(&bytes);
        assert_eq!(large as usize, 16 + top[1].1.len());
        assert_eq!(&bytes[mdat_pos + 4..mdat_pos + 8], b"mdat");
    }

    #[test]
    fn rejects_non_keyframe_first_sample() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        let err = w
            .write_sample(&sample_au(1, false), 0, Duration::from_millis(33), false)
            .unwrap_err();
        assert!(matches!(err, OtomachiError::Media(m) if m.contains("keyframe")));
    }

    #[test]
    fn rejects_decreasing_pts_and_empty_output() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        w.write_sample(&sample_au(0, true), 100, Duration::from_millis(33), true)
            .unwrap();
        let err = w
            .write_sample(&sample_au(1, false), 50, Duration::from_millis(33), false)
            .unwrap_err();
        assert!(matches!(err, OtomachiError::Media(m) if m.contains("non-monotonic")));

        let empty = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        assert!(matches!(
            empty.finish().unwrap_err(),
            OtomachiError::Media(_)
        ));
    }

    #[test]
    fn rejects_codec_config_without_parameter_sets_and_bad_dimensions() {
        assert!(Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &[0, 0, 0, 1, 0x65]).is_err());
        assert!(Mp4Writer::new(Cursor::new(Vec::new()), 0, 360, &codec_config()).is_err());
        assert!(Mp4Writer::new(Cursor::new(Vec::new()), 70_000, 360, &codec_config()).is_err());
    }

    #[test]
    fn chunk_offsets_use_stco_then_co64_beyond_4gib() {
        let small = [ChunkRecord {
            offset: 48,
            samples: 1,
        }];
        let small_box = chunk_offset_box(&small);
        assert_eq!(&small_box[4..8], b"stco");
        // size (4) + type (4) + version/flags (4) + count (4) -> first offset.
        assert_eq!(u32_at(&small_box, 16), 48);

        let big = [
            ChunkRecord {
                offset: 48,
                samples: 1,
            },
            ChunkRecord {
                offset: 5_000_000_000,
                samples: 1,
            },
        ];
        let big_box = chunk_offset_box(&big);
        assert_eq!(&big_box[4..8], b"co64");
        // size (4) + type (4) + version/flags (4) + count (4) + 2 x u64.
        assert_eq!(big_box.len(), 8 + 4 + 4 + 16);
        assert_eq!(&big_box[16..24], &48u64.to_be_bytes());
        assert_eq!(&big_box[24..32], &5_000_000_000u64.to_be_bytes());
    }

    /// AAC-LC frame duration at 48 kHz (1024 samples).
    const AAC_FRAME_NS: i64 = 21_333_333;
    const ASC_48K_STEREO: [u8; 2] = [0x11, 0x90];

    fn audio_config() -> AudioTrackConfig {
        AudioTrackConfig {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: ASC_48K_STEREO.to_vec(),
            average_bitrate: 160_000,
        }
    }

    /// Stand-in for a raw AAC frame: distinct bytes per frame, 4 bytes long.
    fn aac_frame(i: usize) -> Vec<u8> {
        vec![0x21, i as u8, 0x55, 0xAA]
    }

    /// Writes `video_frames` H.264 frames (keyframe every `gop`) and
    /// `audio_frames` AAC frames, merged by pts with video first on ties,
    /// the way the engine feeds the writer.
    fn write_av(video_frames: usize, gop: usize, audio_frames: usize) -> Vec<u8> {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        w.add_audio_track(audio_config()).unwrap();
        let (mut v, mut a) = (0usize, 0usize);
        while v < video_frames || a < audio_frames {
            let v_pts = v as i64 * FRAME_NS;
            let a_pts = a as i64 * AAC_FRAME_NS;
            if a >= audio_frames || (v < video_frames && v_pts <= a_pts) {
                let key = v % gop == 0;
                w.write_sample(
                    &sample_au(v, key),
                    v_pts,
                    Duration::from_nanos(FRAME_NS as u64),
                    key,
                )
                .unwrap();
                v += 1;
            } else {
                w.write_audio_sample(
                    &aac_frame(a),
                    a_pts,
                    Duration::from_nanos(AAC_FRAME_NS as u64),
                )
                .unwrap();
                a += 1;
            }
        }
        w.finish().unwrap().into_inner()
    }

    /// Payloads of the `trak` boxes of a file, in order.
    fn traks(bytes: &[u8]) -> Vec<Vec<u8>> {
        let moov = child(bytes, b"moov");
        boxes(moov)
            .into_iter()
            .filter(|(k, _)| k == b"trak")
            .map(|(_, p)| p.to_vec())
            .collect()
    }

    /// Total decode duration in ticks from `stts`.
    fn stts_total(stbl: &[u8]) -> u64 {
        let stts = child(stbl, b"stts");
        let count = u32_at(stts, 4) as usize;
        (0..count)
            .map(|i| u64::from(u32_at(stts, 8 + i * 8)) * u64::from(u32_at(stts, 12 + i * 8)))
            .sum()
    }

    fn stsz_sizes(stbl: &[u8]) -> Vec<u32> {
        let stsz = child(stbl, b"stsz");
        let count = u32_at(stsz, 8) as usize;
        (0..count).map(|i| u32_at(stsz, 12 + i * 4)).collect()
    }

    /// Chunk offsets of `stco` or `co64`.
    fn chunk_offsets(stbl: &[u8]) -> Vec<u64> {
        if let Some(stco) = boxes(stbl).into_iter().find(|(k, _)| k == b"stco") {
            let p = stco.1;
            (0..u32_at(p, 4) as usize)
                .map(|i| u64::from(u32_at(p, 8 + i * 4)))
                .collect()
        } else {
            let p = child(stbl, b"co64");
            (0..u32_at(p, 4) as usize)
                .map(|i| u64::from_be_bytes(p[8 + i * 8..16 + i * 8].try_into().unwrap()))
                .collect()
        }
    }

    fn stbl_of(trak: &[u8]) -> Vec<u8> {
        child(child(child(trak, b"mdia"), b"minf"), b"stbl").to_vec()
    }

    #[test]
    fn audio_track_is_a_second_soun_trak_with_mp4a_and_esds() {
        let bytes = write_av(60, 30, 100);
        assert_eq!(names(&bytes), ["ftyp", "mdat", "moov"]);
        let tracks = traks(&bytes);
        assert_eq!(tracks.len(), 2);

        let video = &tracks[0];
        let audio = &tracks[1];
        assert_eq!(&child(child(video, b"mdia"), b"hdlr")[8..12], b"vide");
        assert_eq!(&child(child(audio, b"mdia"), b"hdlr")[8..12], b"soun");

        // mdhd timescale: 90 kHz for video, the sample rate for audio.
        assert_eq!(u32_at(child(child(audio, b"mdia"), b"mdhd"), 12), 48_000);
        assert_eq!(u32_at(child(child(video, b"mdia"), b"mdhd"), 12), 90_000);

        // Media headers and sample tables: smhd and no stss for audio.
        let audio_minf = child(child(audio, b"mdia"), b"minf");
        assert_eq!(names(audio_minf), ["smhd", "dinf", "stbl"]);
        assert_eq!(
            names(&stbl_of(audio)),
            ["stsd", "stts", "stsc", "stsz", "stco"]
        );
        assert_eq!(
            names(&stbl_of(video)),
            ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
        );

        // stsd -> mp4a (channels, samplerate 48000.0) -> esds with the ASC.
        let stbl = stbl_of(audio);
        let stsd = child(&stbl, b"stsd");
        let mp4a = child(&stsd[8..], b"mp4a");
        assert_eq!(u16::from_be_bytes([mp4a[16], mp4a[17]]), 2, "channelcount");
        assert_eq!(u32_at(mp4a, 24), 48_000 << 16, "samplerate 16.16");
        let esds = child(&mp4a[28..], b"esds");
        // DecoderSpecificInfo: tag 0x05, length 2, then the ASC.
        assert!(
            esds.windows(4).any(|w| w == [0x05, 0x02, 0x11, 0x90]),
            "ASC missing from esds: {esds:02x?}"
        );
        // Object type 0x40 (MPEG-4 audio) is the first byte of the decoder config.
        assert!(esds.contains(&0x40));
    }

    #[test]
    fn audio_sample_table_counts_sizes_and_ticks() {
        let bytes = write_av(60, 30, 100);
        let audio = traks(&bytes).remove(1);
        let stbl = stbl_of(&audio);
        let sizes = stsz_sizes(&stbl);
        assert_eq!(sizes, vec![4; 100]);
        // Every frame is 1024 samples at 48 kHz, so the track is 100 * 1024 ticks.
        assert_eq!(stts_total(&stbl), 100 * 1024);
        // The stts runs use 1024-tick deltas only (no collisions).
        let stts = child(&stbl, b"stts");
        assert_eq!(u32_at(stts, 4), 1, "one stts run");
        assert_eq!(u32_at(stts, 12), 1024);
    }

    #[test]
    fn audio_chunks_follow_the_video_gop_they_cover() {
        let bytes = write_av(60, 30, 100);
        let tracks = traks(&bytes);
        let video_stbl = stbl_of(&tracks[0]);
        let audio_stbl = stbl_of(&tracks[1]);
        let v_offsets = chunk_offsets(&video_stbl);
        let a_offsets = chunk_offsets(&audio_stbl);
        assert_eq!(v_offsets.len(), 2, "one chunk per GOP");
        assert_eq!(
            a_offsets.len(),
            2,
            "audio: one chunk per GOP boundary + tail"
        );

        let v_sizes = stsz_sizes(&video_stbl);
        let a_sizes = stsz_sizes(&audio_stbl);
        let v0_len: u64 = v_sizes[..30].iter().map(|&s| u64::from(s)).sum();
        let v1_len: u64 = v_sizes[30..].iter().map(|&s| u64::from(s)).sum();
        // Audio before video frame 30 (pts < 1.0 s): 47 frames; the rest is the tail.
        let a0_len: u64 = a_sizes[..47].iter().map(|&s| u64::from(s)).sum();
        let a1_len: u64 = a_sizes[47..].iter().map(|&s| u64::from(s)).sum();

        // File order: V0 | A0 | V1 | A1, each chunk directly after the previous one.
        assert_eq!(v_offsets[0] + v0_len, a_offsets[0], "A0 directly after V0");
        assert_eq!(a_offsets[0] + a0_len, v_offsets[1], "V1 directly after A0");
        assert_eq!(v_offsets[1] + v1_len, a_offsets[1], "A1 directly after V1");
        // The tail ends exactly at the end of mdat (moov follows it).
        let top = boxes(&bytes);
        let ftyp_len = u64::from(u32_at(&bytes, 0));
        let mdat_data_end = ftyp_len + 16 + top[1].1.len() as u64;
        assert_eq!(a_offsets[1] + a1_len, mdat_data_end);
    }

    #[test]
    fn audio_only_before_video_or_out_of_order_is_rejected() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        // No audio track yet.
        assert!(
            w.write_audio_sample(&aac_frame(0), 0, Duration::from_nanos(AAC_FRAME_NS as u64))
                .is_err()
        );
        w.add_audio_track(audio_config()).unwrap();
        // Audio before the first video sample has no origin.
        assert!(
            w.write_audio_sample(&aac_frame(0), 0, Duration::from_nanos(AAC_FRAME_NS as u64))
                .is_err()
        );
        // Origin is the first video sample, here 1 s.
        w.write_sample(
            &sample_au(0, true),
            1_000_000_000,
            Duration::from_nanos(FRAME_NS as u64),
            true,
        )
        .unwrap();
        let dur = Duration::from_nanos(AAC_FRAME_NS as u64);
        assert!(
            w.write_audio_sample(&aac_frame(0), 999_999_999, dur)
                .is_err()
        );
        assert!(w.write_audio_sample(&[], 1_000_000_000, dur).is_err());
        w.write_audio_sample(&aac_frame(0), 1_000_000_000, dur)
            .unwrap();
        w.write_audio_sample(&aac_frame(1), 1_021_333_333, dur)
            .unwrap();
        assert!(
            w.write_audio_sample(&aac_frame(2), 1_010_000_000, dur)
                .is_err()
        );
        assert_eq!(w.audio_sample_count(), 0, "frames are counted once flushed");
        w.finish().unwrap();
    }

    #[test]
    fn add_audio_track_validates_config_and_order() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        let mut bad = audio_config();
        bad.sample_rate = 0;
        assert!(w.add_audio_track(bad).is_err());
        let mut bad = audio_config();
        bad.sample_rate = 70_000;
        assert!(w.add_audio_track(bad).is_err());
        let mut bad = audio_config();
        bad.channels = 0;
        assert!(w.add_audio_track(bad).is_err());
        let mut bad = audio_config();
        bad.audio_specific_config.clear();
        assert!(w.add_audio_track(bad).is_err());
        w.add_audio_track(audio_config()).unwrap();
        assert!(w.add_audio_track(audio_config()).is_err(), "second track");

        let mut late = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        late.write_sample(
            &sample_au(0, true),
            0,
            Duration::from_nanos(FRAME_NS as u64),
            true,
        )
        .unwrap();
        assert!(late.add_audio_track(audio_config()).is_err(), "after video");
    }

    #[test]
    fn audio_only_writer_without_frames_still_fails_finish() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        w.add_audio_track(audio_config()).unwrap();
        assert!(w.finish().is_err(), "video is mandatory");
    }

    fn finish_with(codec: Codec, config: &[u8], sample: &[u8]) -> Vec<u8> {
        let mut w =
            Mp4Writer::new_with_codec(Cursor::new(Vec::new()), 640, 360, codec, config).unwrap();
        let dur = Duration::from_nanos(FRAME_NS as u64);
        w.write_sample(sample, 0, dur, true).unwrap();
        w.write_sample(sample, FRAME_NS, dur, false).unwrap();
        w.finish().unwrap().into_inner()
    }

    /// HEVC and AV1 write their own ftyp brand, sample entry and config box,
    /// store only the stripped samples and list keyframes in `stss`.
    #[test]
    fn hevc_and_av1_sample_entries() {
        let hevc_config = [
            &[0, 0, 0, 1][..],
            &[0x40, 0x01, 0x0c, 0x01],
            &[0, 0, 0, 1],
            &[
                0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x5d, 0xa0,
                0x02, 0x80, 0x80, 0x2e, 0x1f, 0x13, 0x96, 0xb4, 0xa4, 0x21,
            ],
            &[0, 0, 0, 1],
            &[0x44, 0x01, 0xc0],
        ]
        .concat();
        let hevc_au = [
            &[0, 0, 0, 1][..],
            &[0x44, 0x01, 0xc0],
            &[0, 0, 0, 1],
            &[0x26, 1, 0xAF],
        ]
        .concat();
        let av1_tu = [&[0x12, 0x00][..], &[0x32, 0x02, 0xAA, 0xBB]].concat();

        for (codec, config, sample, entry, record, stored) in [
            (
                Codec::Hevc,
                hevc_config,
                hevc_au,
                b"hvc1",
                b"hvcC",
                vec![0, 0, 0, 3, 0x26, 1, 0xAF],
            ),
            (
                Codec::Av1,
                crate::av1::sample_seq_header(),
                av1_tu,
                b"av01",
                b"av1C",
                vec![0x32, 0x02, 0xAA, 0xBB],
            ),
        ] {
            let bytes = finish_with(codec, &config, &sample);
            let top = boxes(&bytes);
            assert!(top[0].1.windows(4).any(|x| x == entry), "{codec:?} brand");
            assert_eq!(&top[1].1[..stored.len()], &stored[..], "{codec:?} sample");
            let moov = child(&bytes, b"moov");
            let stbl = child(
                child(child(child(moov, b"trak"), b"mdia"), b"minf"),
                b"stbl",
            );
            let stsd = child(stbl, b"stsd");
            let entry_box = boxes(&stsd[8..]).remove(0);
            assert_eq!(&entry_box.0, entry);
            assert!(!child(&entry_box.1[78..], record).is_empty());
            // entry_count 1, sync sample 1 only.
            assert_eq!(&child(stbl, b"stss")[4..], &[0, 0, 0, 1, 0, 0, 0, 1]);
        }
    }

    #[test]
    fn preroll_writes_elst_in_both_tracks_and_trims_the_durations() {
        let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
        w.add_audio_track(audio_config()).unwrap();
        w.set_preroll(Duration::from_millis(500));
        for v in 0..60usize {
            let key = v % 30 == 0;
            let pts = v as i64 * FRAME_NS;
            w.write_sample(
                &sample_au(v, key),
                pts,
                Duration::from_nanos(FRAME_NS as u64),
                key,
            )
            .unwrap();
        }
        for a in 0..100usize {
            w.write_audio_sample(
                &[1, 2, 3, 4],
                a as i64 * AAC_FRAME_NS,
                Duration::from_nanos(AAC_FRAME_NS as u64),
            )
            .unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        let tracks = traks(&bytes);
        // (movie ms, media_time) per track: 60 frames = 2000 ms, 100 AAC frames = 2133 ms.
        for (trak, media_time, ms) in [(&tracks[0], 45_000, 1500), (&tracks[1], 24_000, 1633)] {
            assert_eq!(names(trak), ["tkhd", "edts", "mdia"]);
            let elst = child(child(trak, b"edts"), b"elst");
            assert_eq!(u32_at(elst, 4), 1, "entry_count");
            assert_eq!(u32_at(elst, 8), ms, "segment_duration");
            assert_eq!(u32_at(elst, 12), media_time, "media_time");
            assert_eq!(u32_at(elst, 16), 0x0001_0000, "media_rate");
            assert_eq!(u32_at(child(trak, b"tkhd"), 20), ms, "tkhd duration");
        }
        let mvhd = child(child(&bytes, b"moov"), b"mvhd");
        assert_eq!(u32_at(mvhd, 16), 1633);
    }

    #[test]
    fn no_preroll_writes_no_edts() {
        let bytes = write_av(60, 30, 100);
        for trak in traks(&bytes) {
            assert_eq!(names(&trak), ["tkhd", "mdia"]);
        }
    }
}

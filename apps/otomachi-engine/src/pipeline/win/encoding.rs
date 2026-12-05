//! Opening the encoder for the held frame, encoding it and sending the packets.

use otomachi_encoder::EncodedPacket;

use super::video::{Flow, VideoLoop};
use super::*;
use crate::pipeline::{Stage, crop_bgra_to_even, typical_encode};

/// The newest captured frame, repeated while the source is idle.
pub(super) struct Held {
    pub(super) frame: CapturedFrame,
    /// Size of `frame.data` (even-cropped capture).
    pub(super) width: u32,
    pub(super) height: u32,
    /// Encoded size (`encoded_size`): the scaler runs inside the NV12 conversion.
    pub(super) out_width: u32,
    pub(super) out_height: u32,
}

/// Which GPU frame the held one is on: the capture keeps the last two.
#[derive(Debug, Clone, Copy)]
pub(super) enum Which {
    Current,
    Previous,
}

pub(super) enum EncodeError {
    /// The texture route failed: fall back to the CPU path.
    Gpu(OtomachiError),
    Fatal(OtomachiError),
}

impl VideoLoop<'_> {
    /// Encodes the held frame on the active path. `None` when there is no
    /// encoder, held frame or GPU frame.
    pub(super) fn encode_held(
        &mut self,
        which: Which,
    ) -> Result<Option<Vec<EncodedPacket>>, EncodeError> {
        let (Some(enc), Some(held)) = (self.encoder.as_mut(), self.held.as_ref()) else {
            return Ok(None);
        };
        if !self.capture.gpu_frames() {
            return enc
                .encode_scaled_sync(&held.frame, held.width as usize, held.height as usize)
                .map(Some)
                .map_err(EncodeError::Fatal);
        }
        let frame = match which {
            Which::Current => self.capture.gpu_frame(),
            Which::Previous => self.capture.previous_gpu_frame(),
        };
        let Some(frame) = frame else {
            return Ok(None);
        };
        let meta = &held.frame.meta;
        enc.encode_gpu(
            &frame.texture,
            held.width,
            held.height,
            meta.pts,
            meta.duration,
        )
        .map(Some)
        .map_err(EncodeError::Gpu)
    }

    /// Leaves the GPU frame path: later frames come to the CPU, and the held
    /// frame (whose pixels stayed in VRAM) is read back so it can be encoded
    /// and repeated.
    fn leave_gpu_path(&mut self) -> Result<(), OtomachiError> {
        self.capture.set_gpu_frames(false);
        let (data, w, h) = self.capture.read_gpu_frame()?;
        let (data, width, height) = crop_bgra_to_even(data, w, h);
        if let Some(held) = self.held.as_mut() {
            held.frame.data = data;
            held.width = width;
            held.height = height;
        }
        Ok(())
    }

    /// The one reaction to a failed GPU encode: drop the encoder (the next
    /// slot opens one without textures) and read frames on the CPU.
    pub(super) fn leave_failed_gpu_path(
        &mut self,
        error: &OtomachiError,
    ) -> Result<(), OtomachiError> {
        self.encoder = None;
        warn!(%error, "GPU encode failed; switching to the CPU path");
        self.leave_gpu_path()
    }

    /// Opens an encoder for the held frame's output size, draining the previous
    /// one first.
    pub(super) fn ensure_encoder(&mut self) -> Result<(), OtomachiError> {
        let Some(held) = self.held.as_ref() else {
            return Ok(());
        };
        let (width, height) = (held.out_width, held.out_height);
        let current = self.encoder.as_ref().map(|e| {
            let s = e.settings();
            (s.width, s.height)
        });
        if current == Some((width, height)) {
            return Ok(());
        }
        if let Some(mut old) = self.encoder.take() {
            info!(
                from = ?current, to = ?(width, height),
                "resolution changed; recreating encoder"
            );
            self.drain_and_send(&mut old);
        }
        let enc = self.open_encoder(width, height)?;
        if self.capture.gpu_frames() && !enc.gpu_active() {
            warn!(backend = %enc.backend_name(), "GPU frame path unavailable; using the CPU path");
            self.leave_gpu_path()?;
        }
        if !enc.is_hardware() {
            warn!(backend = %enc.backend_name(), "using the CPU H.264 encoder (allowed by config)");
        }
        self.sustained.restart();
        self.pending_stream = Some(StreamInfo {
            width,
            height,
            codec: self.config.codec,
            codec_config: None,
            backend: enc.backend_name().to_string(),
            hardware: enc.is_hardware(),
        });
        self.encoder = Some(enc);
        Ok(())
    }

    fn open_encoder(&self, width: u32, height: u32) -> Result<MfVideoEncoder, OtomachiError> {
        let config = self.config;
        // The device also ranks the encoders when textures are off (ADR-031).
        let options = EncoderOptions {
            device: self.capture.d3d_device(),
            textures: self.capture.gpu_frames(),
            hardware: true,
            software: config.allow_software_encoder,
            preference: config.routes.preference(),
        };
        let settings = EncoderSettings {
            width,
            height,
            fps: config.fps,
            bitrate_kbps: config.bitrate_kbps,
            gop_frames: config.fps,
            codec: config.codec,
        };
        match self.capture.d3d_device() {
            Some(device) if super::cut::split_gpus() => {
                MfVideoEncoder::open_split(settings, options, &device)
            }
            _ => MfVideoEncoder::open(settings, options),
        }
    }

    /// A small copy of the held frame every 2 s (a GPU readback on the GPU
    /// path), for clip thumbnails.
    fn send_thumbnail_when_due(&mut self) -> Flow {
        if self
            .last_thumb
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return Flow::Continue;
        }
        self.last_thumb = Some(Instant::now());
        let thumb = if self.capture.gpu_frames() {
            self.capture
                .with_gpu_frame_bytes(|data, width, height, pitch| {
                    crate::thumbnail::downscale_bgra_rows(
                        data,
                        width,
                        height,
                        pitch,
                        crate::thumbnail::THUMB_WIDTH,
                    )
                })
                .ok()
                .flatten()
        } else {
            self.held
                .as_ref()
                .and_then(|h| crate::thumbnail::downscale_bgra(&h.frame.data, h.width, h.height))
        };
        let delivered = thumb.is_none_or(|t| send(self.tx, PipelineEvent::Thumbnail(t), self.stop));
        if delivered {
            Flow::Continue
        } else {
            Flow::Stop
        }
    }

    /// Stamps, encodes and sends the held frame for the slot at `raw_pts`.
    pub(super) fn encode_slot(&mut self, raw_pts: i64) -> Result<Flow, OtomachiError> {
        self.stamp_held(raw_pts);
        if self.held.is_none() || self.cut_slot()? {
            return Ok(Flow::Continue);
        }
        self.ensure_encoder()?;
        let thumbnail_started = Instant::now();
        if self.send_thumbnail_when_due() == Flow::Stop {
            return Ok(Flow::Stop);
        }
        self.time(Stage::Thumbnail, thumbnail_started);
        let started = Instant::now();
        let packets = match self.encode_held(Which::Current) {
            Ok(Some(packets)) => packets,
            Ok(None) => return Ok(Flow::Continue),
            Err(EncodeError::Gpu(e)) => {
                self.leave_failed_gpu_path(&e)?;
                return Ok(Flow::Continue);
            }
            Err(EncodeError::Fatal(e)) => return Err(e),
        };
        self.time(Stage::Encode, started);
        self.encode_cost = typical_encode(self.encode_cost, started.elapsed());
        self.stats.frames_encoded.fetch_add(1, Ordering::Relaxed);
        let two_intervals = Duration::from_nanos(2 * self.pacer.interval_ns() as u64);
        if started.elapsed() > two_intervals {
            self.stats.slow_encodes.fetch_add(1, Ordering::Relaxed);
        }
        let emitted = Instant::now();
        let flow = self.emit(packets);
        self.time(Stage::Emit, emitted);
        Ok(flow)
    }

    pub(super) fn time(&mut self, stage: Stage, since: Instant) {
        if let Some(metrics) = self.metrics.as_mut() {
            metrics.record(stage, since.elapsed());
        }
    }

    /// Drains `enc` (the current or a replaced encoder) and sends what is left.
    pub(super) fn drain_and_send(&mut self, enc: &mut MfVideoEncoder) {
        match enc.drain_sync() {
            // Draining: a gone receiver needs no handling.
            Ok(packets) => {
                let output = (self.tx, self.stop, self.stats);
                let _ = emit_packets(&mut self.pending_stream, enc, packets, output);
            }
            Err(e) => warn!("encoder drain failed: {e}"),
        }
    }

    /// Sends the current encoder's packets.
    pub(super) fn emit(&mut self, packets: Vec<EncodedPacket>) -> Flow {
        let Some(enc) = self.encoder.as_ref() else {
            return Flow::Continue;
        };
        let output = (self.tx, self.stop, self.stats);
        emit_packets(&mut self.pending_stream, enc, packets, output)
    }
}

/// Sends packets, preceded by the pending stream info (with the codec config
/// the encoder has by now) the first time.
fn emit_packets(
    pending: &mut Option<StreamInfo>,
    enc: &MfVideoEncoder,
    packets: Vec<EncodedPacket>,
    (tx, stop, stats): (&Sink, &AtomicBool, &PipelineStats),
) -> Flow {
    if !packets.is_empty()
        && let Some(mut info) = pending.take()
    {
        info.codec_config = otomachi_encoder::VideoEncoder::codec_config(enc).map(<[u8]>::to_vec);
        if !send(tx, PipelineEvent::Stream(info), stop) {
            return Flow::Stop;
        }
    }
    for p in packets {
        stats.packets.fetch_add(1, Ordering::Relaxed);
        stats
            .bytes
            .fetch_add(p.data.len() as u64, Ordering::Relaxed);
        if !send(tx, PipelineEvent::Packet(p), stop) {
            return Flow::Stop;
        }
    }
    Flow::Continue
}

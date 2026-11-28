//! WASAPI shared-mode capture on a dedicated thread (see ADR-011).

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

use otomachi_common::OtomachiError;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::PCWSTR;

use crate::com::{ComGuard, TaskMem, audio_err};
use crate::devices::{create_enumerator, resolve_endpoint};
use crate::wave::{
    REQUESTED_CHANNELS, REQUESTED_SAMPLE_RATE, SampleKind, StreamFormat, convert_samples,
    qpc_100ns_to_ns, read_mix_format, requested_float_format,
};
use crate::{AudioChunk, AudioFormat, AudioSource};

/// Shared-mode buffer duration in 100 ns units (200 ms of headroom).
const BUFFER_DURATION_HNS: i64 = 2_000_000;
/// Maximum event wait; bounds the latency of [`AudioCapture::stop`].
const EVENT_WAIT_MS: u32 = 100;
/// Chunks queued before new ones are dropped (roughly seconds of audio).
const CHUNK_QUEUE_CAPACITY: usize = 512;

/// A running audio capture.
///
/// [`AudioCapture::start`] returns this handle together with the receiver of
/// [`AudioChunk`]s. Dropping the handle or calling [`stop`](Self::stop) asks the
/// thread to finish and joins it. After that, the receiver yields any buffered
/// chunks and then reports disconnection.
pub struct AudioCapture {
    format: AudioFormat,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), OtomachiError>>>,
}

impl AudioCapture {
    /// Opens `source` in shared mode and starts capturing on a dedicated thread.
    ///
    /// Returns once the device is initialised, so device errors are reported
    /// here rather than later. The receiver yields chunks in capture order.
    pub fn start(source: AudioSource) -> Result<(Self, Receiver<AudioChunk>), OtomachiError> {
        let (chunk_tx, chunk_rx) = mpsc::sync_channel::<AudioChunk>(CHUNK_QUEUE_CAPACITY);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<AudioFormat, OtomachiError>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);

        let handle = thread::Builder::new()
            .name("otomachi-audio".to_owned())
            .spawn(move || capture_thread(&source, &chunk_tx, &thread_stop, &ready_tx))
            .map_err(|e| OtomachiError::Audio(format!("cannot spawn audio thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(format)) => Ok((
                Self {
                    format,
                    stop,
                    thread: Some(handle),
                },
                chunk_rx,
            )),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => Err(OtomachiError::Audio(
                "audio thread terminated during initialization".to_owned(),
            )),
        }
    }

    /// Real format of the delivered samples (negotiated at start).
    #[must_use]
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Stops capture and waits for the thread to finish.
    ///
    /// Returns the error that ended capture early, if any. Calling it again is a no-op.
    pub fn stop(&mut self) -> Result<(), OtomachiError> {
        self.stop.store(true, Ordering::Release);
        let Some(handle) = self.thread.take() else {
            return Ok(());
        };
        handle
            .join()
            .map_err(|_| OtomachiError::Audio("audio thread panicked".to_owned()))?
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            tracing::warn!(error = %e, "audio capture ended with error");
        }
    }
}

/// Body of the capture thread. All COM objects are created and used here.
fn capture_thread(
    source: &AudioSource,
    chunk_tx: &SyncSender<AudioChunk>,
    stop: &AtomicBool,
    ready: &SyncSender<Result<AudioFormat, OtomachiError>>,
) -> Result<(), OtomachiError> {
    let mut session = match Session::open(source) {
        Ok(session) => session,
        Err(e) => {
            // Report through `start`; the thread itself ends cleanly.
            let _ = ready.send(Err(e));
            return Ok(());
        }
    };
    let format = session.format;
    if ready.send(Ok(format)).is_err() {
        return Ok(());
    }
    tracing::info!(
        ?source,
        sample_rate = format.sample_rate,
        channels = format.channels,
        loopback = session.loopback,
        "audio capture started"
    );
    session.run(chunk_tx, stop)
}

/// An initialised and started WASAPI client, owned by the capture thread.
///
/// Field order matters: COM objects are released before `_com` uninitialises COM.
struct Session {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: EventHandle,
    format: AudioFormat,
    kind: SampleKind,
    loopback: bool,
    _com: ComGuard,
}

/// Hands a chunk to the consumer without blocking the capture thread; a slow
/// consumer loses chunks (counted, logged sparsely). False once it is gone.
fn offer(chunk_tx: &SyncSender<AudioChunk>, chunk: AudioChunk, dropped: &mut u64) -> bool {
    match chunk_tx.try_send(chunk) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            *dropped += 1;
            if dropped.is_power_of_two() {
                tracing::warn!(
                    dropped = *dropped,
                    "audio consumer is slow; dropping chunks"
                );
            }
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

impl Session {
    fn open(source: &AudioSource) -> Result<Self, OtomachiError> {
        let com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let endpoint = resolve_endpoint(&enumerator, source)?;

        // SAFETY: CLSCTX_ALL with no activation parameters; COM is initialised above.
        let client: IAudioClient = unsafe { endpoint.device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| audio_err("activate IAudioClient", &e))?;
        let negotiated = initialize(&client, endpoint.loopback)?;

        let event = EventHandle::create()?;
        // SAFETY: the event handle is valid and the client is initialised.
        unsafe { client.SetEventHandle(event.0) }
            .map_err(|e| audio_err("IAudioClient::SetEventHandle", &e))?;
        // SAFETY: the client is initialised; the requested interface is IAudioCaptureClient.
        let capture: IAudioCaptureClient = unsafe { client.GetService() }
            .map_err(|e| audio_err("IAudioClient::GetService", &e))?;
        // SAFETY: the client is initialised with event callbacks and a valid event.
        unsafe { client.Start() }.map_err(|e| audio_err("IAudioClient::Start", &e))?;

        Ok(Self {
            client,
            capture,
            event,
            format: negotiated.format,
            kind: negotiated.kind,
            loopback: endpoint.loopback,
            _com: com,
        })
    }

    /// Event loop: waits for packets, drains them and sends chunks until `stop` is set
    /// or the receiver is dropped.
    fn run(
        &mut self,
        chunk_tx: &SyncSender<AudioChunk>,
        stop: &AtomicBool,
    ) -> Result<(), OtomachiError> {
        let mut dropped: u64 = 0;
        while !stop.load(Ordering::Acquire) {
            // SAFETY: `event` is a valid event handle owned by this session.
            let wait = unsafe { WaitForSingleObject(self.event.0, EVENT_WAIT_MS) };
            if wait == WAIT_TIMEOUT {
                // No packet: loopback is idle or stop was requested. Re-check the flag.
                continue;
            }
            if wait != WAIT_OBJECT_0 {
                return Err(OtomachiError::Audio(format!(
                    "WaitForSingleObject returned {:#010x}",
                    wait.0
                )));
            }
            while let Some(chunk) = self.read_packet()? {
                if !offer(chunk_tx, chunk, &mut dropped) {
                    // The consumer is gone: nothing left to do.
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Reads one packet, if any, and releases it back to WASAPI.
    fn read_packet(&mut self) -> Result<Option<AudioChunk>, OtomachiError> {
        // SAFETY: `capture` is a valid IAudioCaptureClient; no pointers are passed.
        let next = unsafe { self.capture.GetNextPacketSize() }
            .map_err(|e| audio_err("IAudioCaptureClient::GetNextPacketSize", &e))?;
        if next == 0 {
            return Ok(None);
        }

        let mut data: *mut u8 = ptr::null_mut();
        let mut frames: u32 = 0;
        let mut flags: u32 = 0;
        let mut qpc: u64 = 0;
        // SAFETY: all out-pointers reference valid locals; the device position is not requested.
        unsafe {
            self.capture.GetBuffer(
                &mut data,
                &mut frames,
                &mut flags,
                None,
                Some(ptr::addr_of_mut!(qpc)),
            )
        }
        .map_err(|e| audio_err("IAudioCaptureClient::GetBuffer", &e))?;
        if frames == 0 {
            // AUDCLNT_S_BUFFER_EMPTY: nothing to release.
            return Ok(None);
        }

        let channels = usize::from(self.format.channels);
        let frame_count = frames as usize;
        let samples = if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 {
            // The engine flags the packet as silent; its data pointer must not be read.
            vec![0.0_f32; frame_count * channels]
        } else {
            let byte_len = frame_count * channels * self.kind.bytes();
            // SAFETY: GetBuffer returned `frames` valid frames at `data`, i.e. `byte_len`
            // bytes in the negotiated layout. The memory is valid until ReleaseBuffer below.
            let bytes = unsafe { std::slice::from_raw_parts(data, byte_len) };
            convert_samples(self.kind, bytes)
        };
        let pts_ns = qpc_100ns_to_ns(qpc);

        // SAFETY: releasing the same number of frames returned by GetBuffer (non-zero packet).
        unsafe { self.capture.ReleaseBuffer(frames) }
            .map_err(|e| audio_err("IAudioCaptureClient::ReleaseBuffer", &e))?;

        Ok(Some(AudioChunk {
            pts_ns,
            sample_rate: self.format.sample_rate,
            channels: self.format.channels,
            samples,
        }))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the client was started in `open` and is still valid.
        if let Err(e) = unsafe { self.client.Stop() } {
            tracing::warn!(error = %e, "IAudioClient::Stop failed");
        }
    }
}

/// Initialises the client in shared mode.
///
/// First requests `f32` 48 kHz stereo with automatic conversion. If the device
/// rejects it, uses the mix format and reports its real layout; `read_packet`
/// converts it to `f32`.
fn initialize(client: &IAudioClient, loopback: bool) -> Result<StreamFormat, OtomachiError> {
    let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    if loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }

    let requested = requested_float_format();
    // SAFETY: `requested` is a complete WAVEFORMATEXTENSIBLE (cbSize = 22) that lives for
    // the call. Periodicity must be 0 in shared mode; the session GUID is optional.
    let attempt = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER_DURATION_HNS,
            0,
            ptr::addr_of!(requested.Format),
            None,
        )
    };
    match attempt {
        Ok(()) => {
            return Ok(StreamFormat {
                format: AudioFormat {
                    sample_rate: REQUESTED_SAMPLE_RATE,
                    channels: REQUESTED_CHANNELS,
                },
                kind: SampleKind::F32,
            });
        }
        Err(e) => {
            tracing::debug!(error = %e, "device rejected f32 48 kHz stereo; using mix format");
        }
    }

    // SAFETY: GetMixFormat allocates with CoTaskMemAlloc; `mix` frees it on drop.
    let mix = TaskMem(
        unsafe { client.GetMixFormat() }
            .map_err(|e| audio_err("IAudioClient::GetMixFormat", &e))?,
    );
    // SAFETY: `mix` points to the valid format returned by the engine.
    let negotiated = unsafe { read_mix_format(mix.0.cast_const()) }?;
    // SAFETY: `mix` stays alive during the call, and the format is the one the engine reported.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            BUFFER_DURATION_HNS,
            0,
            mix.0.cast_const(),
            None,
        )
    }
    .map_err(|e| audio_err("IAudioClient::Initialize (mix format)", &e))?;
    Ok(negotiated)
}

/// Auto-reset event handle, closed on drop.
struct EventHandle(HANDLE);

impl EventHandle {
    fn create() -> Result<Self, OtomachiError> {
        // SAFETY: default attributes, auto-reset, non-signalled, unnamed. Closed in Drop.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(|e| audio_err("CreateEventW", &e))?;
        Ok(Self(handle))
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: the handle comes from CreateEventW and is closed exactly once.
        if let Err(e) = unsafe { CloseHandle(self.0) } {
            tracing::warn!(error = %e, "CloseHandle on audio event failed");
        }
    }
}

//! Audible clicks for measuring audio/video sync (ADR-042): a short burst
//! every half second on the default output, and for each one the time on the
//! QPC clock (the one frames are stamped with) at which the output plays it,
//! as the audio clock of the device reports it. With gaps, the output stream
//! also stops for a while every few seconds: the PC goes silent and the
//! loopback capture has nothing to deliver.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient, IAudioClock, IAudioRenderClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// Frames between click onsets: half a second.
pub const PERIOD: u64 = RATE as u64 / 2;
/// A 2 ms burst of 4 kHz: a sharp onset that survives AAC.
const BURST: u64 = 96;
const TONE_HZ: f64 = 4000.0;
/// About -14 dBFS.
const LEVEL: f32 = 0.2;

/// With gaps: how long the stream runs, then how long it is stopped.
const RUN: Duration = Duration::from_millis(4200);
const GAP: Duration = Duration::from_millis(2300);

/// Whether the stream is in a gap `since` it started.
fn in_gap(since: Duration) -> bool {
    let cycle = (RUN + GAP).as_millis();
    since.as_millis() % cycle >= RUN.as_millis()
}

/// The sample of the click signal at `frame` of the stream.
fn sample(frame: u64) -> f32 {
    let into = frame % PERIOD;
    // The first period stays silent while the stream settles.
    if frame < PERIOD || into >= BURST {
        return 0.0;
    }
    let phase = std::f64::consts::TAU * TONE_HZ * (into as f64 + 0.5) / f64::from(RATE);
    LEVEL * phase.sin() as f32
}

/// A click and when the output plays its first sample.
struct Played {
    click: u64,
    qpc_ticks: i64,
}

/// COM for the audio thread, released after the audio objects.
struct Com;

impl Com {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: balanced by CoUninitialize in drop, on this thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: matches the successful CoInitializeEx.
        unsafe { CoUninitialize() };
    }
}

struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    frequency: u64,
    capacity: u32,
}

fn format() -> WAVEFORMATEX {
    let block = CHANNELS * 4;
    WAVEFORMATEX {
        // WAVE_FORMAT_IEEE_FLOAT.
        wFormatTag: 3,
        nChannels: CHANNELS,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

impl Output {
    fn open() -> windows::core::Result<Self> {
        // SAFETY: COM is initialised on this thread.
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
        // SAFETY: plain query for the default playback device.
        let device = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }?;
        // SAFETY: activating the audio client of a live device.
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }?;
        let format = format();
        // SAFETY: a complete format that outlives the call; shared mode, 100 ms.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &format,
                None,
            )
        }?;
        // SAFETY: the client is initialised.
        let capacity = unsafe { client.GetBufferSize() }?;
        // SAFETY: as above.
        let render: IAudioRenderClient = unsafe { client.GetService() }?;
        // SAFETY: as above.
        let clock: IAudioClock = unsafe { client.GetService() }?;
        // SAFETY: plain query.
        let frequency = unsafe { clock.GetFrequency() }?;
        Ok(Self {
            client,
            render,
            clock,
            frequency,
            capacity,
        })
    }

    /// Starts or stops the stream. Stopping keeps its position, so clicks
    /// stay datable afterwards.
    fn set_running(&self, run: bool) -> windows::core::Result<()> {
        if run {
            // SAFETY: the initialised client.
            unsafe { self.client.Start() }
        } else {
            // SAFETY: the initialised client.
            unsafe { self.client.Stop() }
        }
    }

    /// Fills the free part of the buffer with the signal from `next` on.
    fn fill(&self, next: &mut u64) -> windows::core::Result<()> {
        // SAFETY: plain query on a started or initialised client.
        let queued = unsafe { self.client.GetCurrentPadding() }?;
        let free = self.capacity.saturating_sub(queued);
        if free == 0 {
            return Ok(());
        }
        // SAFETY: asking for at most the free frames.
        let data = unsafe { self.render.GetBuffer(free) }?;
        // SAFETY: the buffer holds `free` frames of two f32 samples until released.
        let out = unsafe {
            std::slice::from_raw_parts_mut(data.cast::<f32>(), free as usize * CHANNELS as usize)
        };
        for frame in out.chunks_exact_mut(CHANNELS as usize) {
            frame.fill(sample(*next));
            *next += 1;
        }
        // SAFETY: releasing exactly the frames taken.
        unsafe { self.render.ReleaseBuffer(free, 0) }
    }

    /// The stream frame being played and the QPC time (100 ns) of that reading.
    fn position(&self) -> windows::core::Result<(f64, i64)> {
        let (mut position, mut qpc) = (0u64, 0u64);
        // SAFETY: valid out-pointers.
        unsafe { self.clock.GetPosition(&mut position, Some(&mut qpc)) }?;
        let frames = position as f64 / self.frequency as f64 * f64::from(RATE);
        Ok((frames, i64::try_from(qpc).unwrap_or(i64::MAX)))
    }
}

fn play(stop: &AtomicBool, gaps: bool) -> windows::core::Result<Vec<Played>> {
    let _com = Com::new()?;
    let output = Output::open()?;
    let mut next = 0;
    output.fill(&mut next)?;
    // SAFETY: an initialised client with a filled buffer.
    unsafe { output.client.Start() }?;
    let mut played = Vec::new();
    let mut awaiting = 1;
    let (started, mut running) = (std::time::Instant::now(), true);
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
        let wanted = !(gaps && in_gap(started.elapsed()));
        if wanted != running {
            output.set_running(wanted)?;
            running = wanted;
        }
        if !running {
            continue;
        }
        output.fill(&mut next)?;
        let (frame, qpc) = output.position()?;
        // Once a click has gone out, date it from this fresh reading.
        let onset = (awaiting * PERIOD) as f64;
        if frame >= onset {
            let before = (frame - onset) / f64::from(RATE);
            played.push(Played {
                click: awaiting,
                qpc_ticks: qpc - (before * 1e7).round() as i64,
            });
            awaiting += 1;
        }
    }
    // SAFETY: the started client.
    unsafe { output.client.Stop() }?;
    Ok(played)
}

/// The clicks playing in the background until [`Clicks::finish`].
pub struct Clicks {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<Vec<Played>, String>>,
    path: PathBuf,
}

impl Clicks {
    pub fn start(path: PathBuf, gaps: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        Self {
            thread: std::thread::spawn(move || play(&flag, gaps).map_err(|e| e.to_string())),
            stop,
            path,
        }
    }

    /// Stops the sound and writes the CSV of when each click played.
    pub fn finish(self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        let played = self
            .thread
            .join()
            .map_err(|_| "the click thread panicked".to_string())??;
        let mut text = Vec::new();
        writeln!(text, "click,played_qpc").map_err(|e| e.to_string())?;
        for p in played {
            writeln!(text, "{},{}", p.click, p.qpc_ticks).map_err(|e| e.to_string())?;
        }
        std::fs::write(&self.path, text).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_follow_each_run() {
        assert!(!in_gap(Duration::from_millis(0)));
        assert!(!in_gap(RUN - Duration::from_millis(1)));
        assert!(in_gap(RUN));
        assert!(!in_gap(RUN + GAP));
    }

    #[test]
    fn clicks_start_each_period_after_a_silent_first_one() {
        assert!((0..BURST).all(|f| sample(f) == 0.0));
        assert!(sample(PERIOD).abs() > 0.0);
        assert_eq!(sample(PERIOD + BURST), 0.0);
        assert_eq!(sample(2 * PERIOD + 1), sample(PERIOD + 1));
        assert!((0..3 * PERIOD).all(|f| sample(f).abs() <= LEVEL));
    }
}

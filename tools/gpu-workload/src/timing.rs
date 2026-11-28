//! GPU time of the scene per frame (timestamp queries, never waited on) and a
//! precise frame limiter.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_QUERY, D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP,
    D3D11_QUERY_TIMESTAMP_DISJOINT, ID3D11Device, ID3D11DeviceContext, ID3D11Query,
};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::PCWSTR;

/// Frames that can be waiting for their GPU time.
const SLOTS: usize = 8;
/// `D3D11_ASYNC_GETDATA_DONOTFLUSH`.
const DO_NOT_FLUSH: u32 = 1;

struct Slot {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
}

pub struct GpuTimer {
    slots: Vec<Slot>,
    next: usize,
    pending: VecDeque<usize>,
    open: Option<usize>,
}

fn query(device: &ID3D11Device, kind: D3D11_QUERY) -> windows::core::Result<ID3D11Query> {
    let desc = D3D11_QUERY_DESC {
        Query: kind,
        MiscFlags: 0,
    };
    let mut out = None;
    // SAFETY: valid description and out-pointer.
    unsafe { device.CreateQuery(&desc, Some(&mut out)) }?;
    out.ok_or_else(windows::core::Error::empty)
}

/// The query's data if the GPU has produced it.
fn ready<T: Copy + Default>(context: &ID3D11DeviceContext, query: &ID3D11Query) -> Option<T> {
    let mut value = T::default();
    // The raw call tells "not ready" (S_FALSE) apart from success.
    // SAFETY: `value` is exactly the size passed for this query type.
    let status = unsafe {
        (windows::core::Interface::vtable(context).GetData)(
            windows::core::Interface::as_raw(context),
            windows::core::Interface::as_raw(query),
            (&raw mut value).cast(),
            size_of::<T>() as u32,
            DO_NOT_FLUSH,
        )
    };
    (status.0 == 0).then_some(value)
}

impl GpuTimer {
    pub fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
        let slots = (0..SLOTS)
            .map(|_| {
                Ok(Slot {
                    disjoint: query(device, D3D11_QUERY_TIMESTAMP_DISJOINT)?,
                    start: query(device, D3D11_QUERY_TIMESTAMP)?,
                    end: query(device, D3D11_QUERY_TIMESTAMP)?,
                })
            })
            .collect::<windows::core::Result<Vec<_>>>()?;
        Ok(Self {
            slots,
            next: 0,
            pending: VecDeque::new(),
            open: None,
        })
    }

    /// Starts timing, unless every slot is still waiting for the GPU.
    pub fn begin(&mut self, context: &ID3D11DeviceContext) {
        if self.pending.len() >= SLOTS {
            return;
        }
        let slot = &self.slots[self.next];
        // SAFETY: queries of this context's device.
        unsafe { context.Begin(&slot.disjoint) };
        // SAFETY: as above; timestamps only use End.
        unsafe { context.End(&slot.start) };
        self.open = Some(self.next);
    }

    pub fn end(&mut self, context: &ID3D11DeviceContext) {
        let Some(index) = self.open.take() else {
            return;
        };
        let slot = &self.slots[index];
        // SAFETY: closes the queries opened by `begin`.
        unsafe { context.End(&slot.end) };
        // SAFETY: as above.
        unsafe { context.End(&slot.disjoint) };
        self.pending.push_back(index);
        self.next = (index + 1) % SLOTS;
    }

    /// Appends the times that are ready, oldest first, without waiting.
    pub fn collect(&mut self, context: &ID3D11DeviceContext, out: &mut VecDeque<f64>) {
        while let Some(&index) = self.pending.front() {
            let slot = &self.slots[index];
            let Some(disjoint) =
                ready::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>(context, &slot.disjoint)
            else {
                return;
            };
            let (Some(start), Some(end)) = (
                ready::<u64>(context, &slot.start),
                ready::<u64>(context, &slot.end),
            ) else {
                return;
            };
            self.pending.pop_front();
            if !disjoint.Disjoint.as_bool() && disjoint.Frequency > 0 {
                out.push_back(
                    end.saturating_sub(start) as f64 * 1000.0 / disjoint.Frequency as f64,
                );
            }
        }
    }
}

/// Holds frames to a fixed rate: a high-resolution timer, then a short spin.
pub struct Limiter {
    timer: HANDLE,
    interval: Duration,
    next: Instant,
}

impl Limiter {
    /// `None` when uncapped.
    pub fn new(fps: u32) -> windows::core::Result<Option<Self>> {
        if fps == 0 {
            return Ok(None);
        }
        // SAFETY: unnamed timer with documented flags.
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }?;
        Ok(Some(Self {
            timer,
            interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
            next: Instant::now(),
        }))
    }

    pub fn wait(&mut self) {
        self.next += self.interval;
        let now = Instant::now();
        // Far behind (a stall): do not try to catch up with a burst.
        if now > self.next + self.interval * 4 {
            self.next = now;
            return;
        }
        let sleep = self.next.saturating_duration_since(now);
        if sleep > Duration::from_micros(700) {
            self.sleep(sleep - Duration::from_micros(500));
        }
        while Instant::now() < self.next {
            std::hint::spin_loop();
        }
    }

    fn sleep(&self, duration: Duration) {
        // Negative: relative time, in 100 ns units.
        let due = -i64::try_from(duration.as_nanos() / 100).unwrap_or(0);
        // SAFETY: a live timer handle and a valid due time.
        if unsafe { SetWaitableTimer(self.timer, &due, 0, None, None, false) }.is_ok() {
            // SAFETY: waiting on the timer just set.
            let _ = unsafe { WaitForSingleObject(self.timer, INFINITE) };
        }
    }
}

//! Suspend/resume notifications for the engine, independent of the dashboard.
#![allow(
    unsafe_code,
    reason = "Win32 power notification registration and callback"
)]

use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, watch};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
    PowerUnregisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

use crate::service::EngineService;

#[derive(Clone, Copy, Default)]
struct PowerSignal {
    suspended: bool,
    suspend_count: u64,
}

// One engine session per process. The callback never follows a pointer into
// the runtime or to an owner which may already be shutting down.
static EVENTS: Mutex<Option<watch::Sender<PowerSignal>>> = Mutex::new(None);

unsafe extern "system" fn signal(_: *const c_void, kind: u32, _: *const c_void) -> u32 {
    if let Some(sender) = EVENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        sender.send_if_modified(|event| match kind {
            PBT_APMSUSPEND if !event.suspended => {
                event.suspended = true;
                event.suspend_count += 1;
                true
            }
            PBT_APMRESUMEAUTOMATIC if event.suspended => {
                event.suspended = false;
                true
            }
            _ => false,
        });
    }
    0
}

pub(crate) struct PowerRegistration(HPOWERNOTIFY);

impl PowerRegistration {
    pub(crate) fn start(service: Arc<AsyncMutex<EngineService>>) -> Option<Self> {
        let (sender, mut events) = watch::channel(PowerSignal::default());
        *EVENTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        let parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(signal),
            Context: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: Windows reads the callback parameters at registration. The
        // callback is a static function and needs no context pointer.
        let status = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE((&raw const parameters).cast_mut().cast()),
                &raw mut handle,
            )
        };
        if let Err(error) = status.ok() {
            EVENTS.lock().unwrap_or_else(PoisonError::into_inner).take();
            tracing::warn!(%error, "power notifications unavailable");
            return None;
        }
        tokio::spawn(async move {
            let mut last_suspend = 0;
            while events.changed().await.is_ok() {
                let event = *events.borrow_and_update();
                let mut service = service.lock().await;
                if event.suspend_count != last_suspend {
                    service.suspend_capture();
                    last_suspend = event.suspend_count;
                }
                if !event.suspended {
                    service.resume_after_suspend();
                }
            }
        });
        Some(Self(HPOWERNOTIFY(handle as isize)))
    }
}

impl Drop for PowerRegistration {
    fn drop(&mut self) {
        // SAFETY: this registration was created successfully and is owned here.
        let _ = unsafe { PowerUnregisterSuspendResumeNotification(self.0) };
        EVENTS.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

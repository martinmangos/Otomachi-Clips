//! Global "save replay" hotkey for the engine process.
//!
//! `EngineConfig::hotkey_save` (default `Ctrl+Shift+F9`, overridable with
//! `--hotkey`) is parsed into `RegisterHotKey` arguments. A dedicated thread
//! owns the registration and its message loop, so the hotkey works while a
//! game has focus and without the desktop dashboard running. Each press is
//! sent over a Tokio channel and saves the full configured replay duration.
//!
//! [`HotkeyController`] changes the combo at runtime (ADR-022): the new one is
//! registered on a fresh thread first and the old thread is stopped only after
//! that succeeded, so a taken combo leaves the previous one active.

use std::time::{Duration, Instant};

use thiserror::Error;

/// Repeated presses closer than this are ignored.
pub const SAVE_DEBOUNCE: Duration = Duration::from_secs(1);

const MOD_ALT: u32 = 0x0001;
const MOD_CONTROL: u32 = 0x0002;
const MOD_SHIFT: u32 = 0x0004;
const MOD_WIN: u32 = 0x0008;
const MOD_NOREPEAT: u32 = 0x4000;

/// A parsed hotkey: `RegisterHotKey` modifier flags and virtual-key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    /// `MOD_*` flags, always including `MOD_NOREPEAT`.
    pub modifiers: u32,
    /// Virtual-key code (`VK_*`).
    pub vk: u32,
}

/// Action delivered to the engine when the hotkey fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    SaveReplay,
}

/// What the service needs from the hotkey owner (implemented by
/// `HotkeyController`; faked in tests).
pub trait HotkeyBinding: Send {
    /// Makes `combo` the active hotkey. On error the previous one stays active.
    fn rebind(&mut self, combo: &str) -> Result<(), HotkeyError>;

    /// The combo currently registered with the OS, if any.
    fn active(&self) -> Option<&str>;
}

/// Errors from parsing or registering the global hotkey.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HotkeyError {
    #[error("invalid hotkey '{combo}': {reason}")]
    Parse { combo: String, reason: String },
    #[error("cannot register hotkey '{combo}': {reason}")]
    Register { combo: String, reason: String },
    #[error("cannot start hotkey thread: {0}")]
    Thread(String),
}

/// Parses a combo such as `"Ctrl+Shift+F9"`, `"Alt+F10"` or `"Ctrl+Alt+S"`.
///
/// Rules: tokens are separated by `+`, matched case-insensitively and trimmed.
/// Modifiers are `Ctrl`/`Control`, `Shift`, `Alt` and `Win`; each may appear at
/// most once. Exactly one key is required: `A`-`Z`, `0`-`9` or `F1`-`F24`.
/// At least one modifier is required so a bare key cannot be grabbed globally.
pub fn parse_combo(text: &str) -> Result<Combo, HotkeyError> {
    let fail = |reason: String| HotkeyError::Parse {
        combo: text.to_string(),
        reason,
    };

    let mut modifiers = 0u32;
    let mut key: Option<u32> = None;
    for raw in text.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            return Err(fail("empty token (check for a doubled '+')".to_string()));
        }
        let upper = token.to_ascii_uppercase();
        let modifier = match upper.as_str() {
            "CTRL" | "CONTROL" => Some(MOD_CONTROL),
            "SHIFT" => Some(MOD_SHIFT),
            "ALT" => Some(MOD_ALT),
            "WIN" => Some(MOD_WIN),
            _ => None,
        };
        if let Some(flag) = modifier {
            if modifiers & flag != 0 {
                return Err(fail(format!("modifier '{token}' is repeated")));
            }
            modifiers |= flag;
            continue;
        }
        if key.is_some() {
            return Err(fail(format!("more than one key (extra: '{token}')")));
        }
        let vk = key_code(&upper).ok_or_else(|| fail(format!("unknown key '{token}'")))?;
        key = Some(vk);
    }

    let vk = key.ok_or_else(|| fail("no key, only modifiers".to_string()))?;
    if modifiers == 0 {
        return Err(fail(
            "at least one modifier (Ctrl, Shift, Alt or Win) is required".to_string(),
        ));
    }
    Ok(Combo {
        modifiers: modifiers | MOD_NOREPEAT,
        vk,
    })
}

/// Maps an upper-case key name to its virtual-key code.
fn key_code(name: &str) -> Option<u32> {
    match name.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => Some(u32::from(*c)),
        [b'F', digits @ ..] => {
            let n: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
            // VK_F1 = 0x70 .. VK_F24 = 0x87.
            (1..=24).contains(&n).then_some(0x6F + n)
        }
        _ => None,
    }
}

/// Suppresses events that arrive within `window` of the last accepted one.
#[derive(Debug)]
pub struct Debouncer {
    window: Duration,
    last_accepted: Option<Instant>,
}

impl Debouncer {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last_accepted: None,
        }
    }

    /// Returns `true` when an event at `now` should be handled.
    pub fn accept(&mut self, now: Instant) -> bool {
        match self.last_accepted {
            Some(last) if now.saturating_duration_since(last) < self.window => false,
            _ => {
                self.last_accepted = Some(now);
                true
            }
        }
    }
}

#[cfg(windows)]
pub use platform::HotkeyController;

#[cfg(windows)]
#[allow(unsafe_code)] // Win32 hotkey registration and message loop.
mod platform {
    use std::sync::mpsc::{SyncSender, sync_channel};
    use std::thread::JoinHandle;
    use std::time::Instant;

    use std::sync::{Arc, Weak};

    use tokio::sync::Mutex;
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
    use tracing::{debug, info, warn};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MB_OK, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
    };
    use windows::core::HRESULT;

    use super::{
        Combo, Debouncer, HotkeyBinding, HotkeyError, HotkeyEvent, SAVE_DEBOUNCE, parse_combo,
    };
    use crate::service::EngineService;

    /// Id passed to `RegisterHotKey`; unique within the hotkey thread.
    const HOTKEY_ID: i32 = 1;
    /// `ERROR_HOTKEY_ALREADY_REGISTERED`.
    const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

    /// Owns the hotkey thread. Dropping it posts `WM_QUIT`, which makes the
    /// thread unregister the hotkey, and then joins the thread.
    pub struct HotkeyHandle {
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl HotkeyHandle {
        fn shutdown(&mut self) {
            if let Some(thread) = self.thread.take() {
                // SAFETY: posting WM_QUIT only enqueues a message on the
                // hotkey thread's queue. If the thread already exited the call
                // fails, which is harmless and ignored.
                let _ =
                    unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
                let _ = thread.join();
            }
        }
    }

    impl Drop for HotkeyHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    /// Registers `combo_text` on a dedicated thread and forwards presses to
    /// `events`. Fails with [`HotkeyError`] if the combo is invalid or already
    /// taken by another application or registration.
    pub fn spawn(
        combo_text: &str,
        events: UnboundedSender<HotkeyEvent>,
    ) -> Result<HotkeyHandle, HotkeyError> {
        let combo = parse_combo(combo_text)?;
        let (ready_tx, ready_rx) = sync_channel::<Result<u32, String>>(1);

        let thread = std::thread::Builder::new()
            .name("otomachi-hotkey".to_string())
            .spawn(move || run(combo, &events, &ready_tx))
            .map_err(|e| HotkeyError::Thread(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(HotkeyHandle {
                thread_id,
                thread: Some(thread),
            }),
            Ok(Err(reason)) => {
                let _ = thread.join();
                Err(HotkeyError::Register {
                    combo: combo_text.to_string(),
                    reason,
                })
            }
            Err(_) => {
                let _ = thread.join();
                Err(HotkeyError::Thread(
                    "hotkey thread exited before registering".to_string(),
                ))
            }
        }
    }

    /// Body of the hotkey thread: register, report the thread id, pump
    /// messages until `WM_QUIT`, then unregister.
    fn run(
        combo: Combo,
        events: &UnboundedSender<HotkeyEvent>,
        ready: &SyncSender<Result<u32, String>>,
    ) {
        // SAFETY: plain Win32 calls made on this thread only. `PeekMessageW`
        // with `PM_NOREMOVE` creates the thread's message queue before the
        // hotkey is registered and before its id is published, so
        // `PostThreadMessageW` targets a valid queue. `RegisterHotKey` with
        // a NULL window delivers `WM_HOTKEY` to this queue.
        unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

            if let Err(err) = RegisterHotKey(
                None,
                HOTKEY_ID,
                HOT_KEY_MODIFIERS(combo.modifiers),
                combo.vk,
            ) {
                let reason = if err.code() == HRESULT::from_win32(ERROR_HOTKEY_ALREADY_REGISTERED) {
                    "combination already in use by another application".to_string()
                } else {
                    err.to_string()
                };
                let _ = ready.send(Err(reason));
                return;
            }
            let _ = ready.send(Ok(GetCurrentThreadId()));

            loop {
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    -1 => {
                        warn!("GetMessageW failed; stopping global hotkey");
                        break;
                    }
                    0 => break, // WM_QUIT
                    _ => {
                        if msg.message == WM_HOTKEY
                            && msg.wParam.0 == HOTKEY_ID as usize
                            && events.send(HotkeyEvent::SaveReplay).is_err()
                        {
                            break; // receiver gone: nobody left to save clips
                        }
                    }
                }
            }

            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
    }

    /// Plays the default system notification sound. Best effort.
    fn beep() {
        // SAFETY: MessageBeep only plays a system sound; no pointers involved.
        let _ = unsafe { MessageBeep(MB_OK) };
    }

    /// Owns the registration of the save hotkey and the task that turns
    /// presses into replay saves.
    pub struct HotkeyController {
        events: UnboundedSender<HotkeyEvent>,
        handle: Option<HotkeyHandle>,
        combo: Option<String>,
    }

    impl HotkeyController {
        /// Starts the task that saves the replay on each press. Registers
        /// nothing yet: call [`HotkeyBinding::rebind`]. Needs a Tokio runtime.
        pub fn new(service: &Arc<Mutex<EngineService>>) -> Self {
            let (tx, mut rx) = unbounded_channel();
            // Weak: the service owns this controller, so a strong reference would be a cycle.
            let service: Weak<Mutex<EngineService>> = Arc::downgrade(service);
            tokio::spawn(async move {
                let mut debounce = Debouncer::new(SAVE_DEBOUNCE);
                while let Some(event) = rx.recv().await {
                    match event {
                        HotkeyEvent::SaveReplay => {
                            if !debounce.accept(Instant::now()) {
                                debug!("save hotkey ignored (debounce)");
                                continue;
                            }
                            let Some(service) = service.upgrade() else {
                                break;
                            };
                            save_from_hotkey(&service).await;
                        }
                    }
                }
            });
            Self::with_events(tx)
        }

        /// A controller that only forwards presses to `events` (no save task).
        pub fn with_events(events: UnboundedSender<HotkeyEvent>) -> Self {
            Self {
                events,
                handle: None,
                combo: None,
            }
        }
    }

    impl HotkeyBinding for HotkeyController {
        fn rebind(&mut self, combo: &str) -> Result<(), HotkeyError> {
            let wanted = parse_combo(combo)?;
            // Registering our own combo again would be refused as "in use".
            if self.combo.as_deref().and_then(|c| parse_combo(c).ok()) == Some(wanted) {
                return Ok(());
            }
            let handle = spawn(combo, self.events.clone())?;
            // Replacing drops the old handle: its thread unregisters the old combo.
            self.handle = Some(handle);
            self.combo = Some(combo.to_string());
            info!(combo, "global save hotkey registered");
            Ok(())
        }

        fn active(&self) -> Option<&str> {
            self.combo.as_deref()
        }
    }

    async fn save_from_hotkey(service: &Mutex<EngineService>) {
        let mut guard = service.lock().await;
        match guard.save_quick("hotkey").await {
            Ok(saved) => {
                info!(clip_id = %saved.id, path = %saved.path.display(), "hotkey: replay saved");
                beep();
            }
            Err(err) => warn!(%err, "hotkey: replay save failed"),
        }
    }

    #[cfg(test)]
    mod tests {
        use std::time::Duration;

        use tokio::sync::mpsc::UnboundedReceiver;
        use tokio::sync::mpsc::error::TryRecvError;

        use super::*;

        fn wait_for_event(rx: &mut UnboundedReceiver<HotkeyEvent>) -> Option<HotkeyEvent> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match rx.try_recv() {
                    Ok(event) => return Some(event),
                    Err(TryRecvError::Disconnected) => return None,
                    Err(TryRecvError::Empty) => {
                        if Instant::now() > deadline {
                            return None;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        }

        #[test]
        fn registered_hotkey_delivers_event() {
            // Rare combination so it does not clash with a real user binding.
            let (tx, mut rx) = unbounded_channel();
            let handle = spawn("Ctrl+Alt+Shift+F24", tx).expect("registration should succeed");

            // SAFETY: simulates the system delivering WM_HOTKEY to the hotkey
            // thread's queue; the thread is alive until `stop` below.
            unsafe {
                PostThreadMessageW(
                    handle.thread_id,
                    WM_HOTKEY,
                    WPARAM(HOTKEY_ID as usize),
                    LPARAM(0),
                )
            }
            .expect("posting WM_HOTKEY should succeed");

            assert_eq!(wait_for_event(&mut rx), Some(HotkeyEvent::SaveReplay));
            drop(handle); // WM_QUIT + join; must not hang.
        }

        #[test]
        fn registering_same_combo_twice_fails_cleanly() {
            let (tx1, _rx1) = unbounded_channel();
            let first = spawn("Ctrl+Alt+Shift+F23", tx1).expect("first registration");

            let (tx2, _rx2) = unbounded_channel();
            let second = spawn("Ctrl+Alt+Shift+F23", tx2);
            assert!(
                matches!(&second, Err(HotkeyError::Register { .. })),
                "second registration should be rejected, got {:?}",
                second.as_ref().err()
            );

            drop(first);
        }

        #[test]
        fn rebind_switches_combo_and_failure_keeps_the_old_one() {
            // F20..F22 are used by no other test: registrations are system-wide.
            let (tx, _rx) = unbounded_channel();
            let mut controller = HotkeyController::with_events(tx);
            assert_eq!(controller.active(), None);

            controller.rebind("Ctrl+Alt+Shift+F20").expect("first bind");
            assert_eq!(controller.active(), Some("Ctrl+Alt+Shift+F20"));
            // Same combo again (any spelling) is a no-op, not "in use".
            controller.rebind("ctrl+alt+shift+f20").expect("same combo");

            controller.rebind("Ctrl+Alt+Shift+F21").expect("switch");
            assert_eq!(controller.active(), Some("Ctrl+Alt+Shift+F21"));
            // The old combo was released...
            let (tx, _rx) = unbounded_channel();
            drop(spawn("Ctrl+Alt+Shift+F20", tx).expect("F20 must be free again"));

            // ...and a taken combo is refused without losing the current one.
            let (tx, _rx) = unbounded_channel();
            let squatter = spawn("Ctrl+Alt+Shift+F22", tx).expect("squatter");
            assert!(matches!(
                controller.rebind("Ctrl+Alt+Shift+F22"),
                Err(HotkeyError::Register { .. })
            ));
            assert!(matches!(
                controller.rebind("nonsense"),
                Err(HotkeyError::Parse { .. })
            ));
            assert_eq!(controller.active(), Some("Ctrl+Alt+Shift+F21"));
            let (tx, _rx) = unbounded_channel();
            assert!(
                spawn("Ctrl+Alt+Shift+F21", tx).is_err(),
                "F21 must still be registered by the controller"
            );
            drop(squatter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL_SHIFT: u32 = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;

    #[test]
    fn parses_ctrl_shift_f9() {
        assert_eq!(
            parse_combo("Ctrl+Shift+F9").unwrap(),
            Combo {
                modifiers: CTRL_SHIFT,
                vk: 0x78
            }
        );
    }

    #[test]
    fn parses_alt_f10() {
        assert_eq!(
            parse_combo("Alt+F10").unwrap(),
            Combo {
                modifiers: MOD_ALT | MOD_NOREPEAT,
                vk: 0x79
            }
        );
    }

    #[test]
    fn parses_ctrl_alt_letter() {
        assert_eq!(
            parse_combo("Ctrl+Alt+S").unwrap(),
            Combo {
                modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                vk: u32::from(b'S'),
            }
        );
    }

    #[test]
    fn parses_digits_win_and_f24() {
        assert_eq!(
            parse_combo("Win+1").unwrap(),
            Combo {
                modifiers: MOD_WIN | MOD_NOREPEAT,
                vk: u32::from(b'1'),
            }
        );
        assert_eq!(parse_combo("Control+Alt+Shift+F24").unwrap().vk, 0x87);
        assert_eq!(parse_combo("Ctrl+F1").unwrap().vk, 0x70);
    }

    #[test]
    fn is_case_insensitive_and_ignores_spaces() {
        let expected = parse_combo("Ctrl+Shift+F9").unwrap();
        assert_eq!(parse_combo("ctrl+shift+f9").unwrap(), expected);
        assert_eq!(parse_combo("CTRL+SHIFT+F9").unwrap(), expected);
        assert_eq!(parse_combo("  Ctrl + Shift +  f9 ").unwrap(), expected);
    }

    #[test]
    fn rejects_invalid_combinations() {
        let invalid = [
            "",
            "   ",
            "F9",
            "Ctrl",
            "Ctrl+",
            "Ctrl++S",
            "Ctrl+Shift+",
            "Ctrl+Shift",
            "Ctrl+Shift+F9+F10",
            "Ctrl+X+S",
            "Ctrl+Ctrl+S",
            "Ctrl+Foo",
            "Ctrl+F0",
            "Ctrl+F25",
            "Ctrl+Space",
        ];
        for combo in invalid {
            assert!(parse_combo(combo).is_err(), "{combo:?} should be rejected");
        }
    }

    #[test]
    fn parse_error_names_the_combo() {
        let err = parse_combo("Ctrl+Foo").unwrap_err();
        assert!(err.to_string().contains("Ctrl+Foo"), "{err}");
    }

    #[test]
    fn debouncer_drops_events_inside_window() {
        let mut debounce = Debouncer::new(Duration::from_secs(1));
        let t0 = Instant::now();
        assert!(debounce.accept(t0));
        assert!(!debounce.accept(t0 + Duration::from_millis(500)));
        assert!(!debounce.accept(t0 + Duration::from_millis(999)));
        assert!(debounce.accept(t0 + Duration::from_millis(1000)));
        // The window restarts from the last accepted event, not the dropped one.
        assert!(!debounce.accept(t0 + Duration::from_millis(1500)));
        assert!(debounce.accept(t0 + Duration::from_millis(2000)));
    }
}

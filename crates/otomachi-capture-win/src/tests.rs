use super::*;
use crate::copy::copy_pitched_rows;

#[test]
fn monitors_enumerate() {
    let m = enumerate_monitors().expect("enumerate");
    if m.is_empty() {
        eprintln!("SKIP: no monitor (headless session)");
        return;
    }
    for d in &m {
        assert!(d.width > 0 && d.height > 0, "bad size: {d:?}");
    }
}

#[test]
fn windows_enumerate_does_not_fail() {
    let w = enumerate_windows().expect("enumerate windows");
    assert!(w.iter().all(|x| !x.title.trim().is_empty()));
}

fn win(hwnd: isize, pid: u32) -> WindowInfo {
    WindowInfo {
        hwnd,
        title: format!("w{hwnd}"),
        pid,
    }
}

#[test]
fn main_window_is_largest_visible_of_pid() {
    let windows = [win(1, 7), win(2, 7), win(3, 7), win(4, 8), win(5, 7)];
    // hwnd 3 is minimized/hidden (None), hwnd 4 belongs to another pid.
    let area = |h: isize| match h {
        1 => Some(100),
        2 => Some(500),
        3 => None,
        4 => Some(9_999),
        _ => Some(250),
    };
    let picked = select_main_window(7, &windows, area).expect("main window");
    assert_eq!(picked.hwnd, 2);
    assert_eq!(picked.pid, 7);
}

#[test]
fn main_window_none_when_pid_has_no_capturable_window() {
    let windows = [win(1, 7), win(2, 9)];
    assert!(select_main_window(7, &windows, |_| None).is_none());
    assert!(select_main_window(42, &windows, |_| Some(1)).is_none());
}

#[tokio::test]
async fn application_capture_of_existing_window() {
    if !WgcCapture::is_supported() {
        eprintln!("SKIP: Windows Graphics Capture not supported");
        return;
    }
    let Some(w) = enumerate_windows()
        .expect("windows")
        .into_iter()
        .find(|w| window_area(w.hwnd).is_some())
    else {
        eprintln!("SKIP: no visible window to capture");
        return;
    };
    let source = CaptureSource::Application { pid: w.pid };
    let mut cap = WgcCapture::new(source.clone());
    if let Err(e) = cap.start().await {
        eprintln!("SKIP: application capture could not start: {e}");
        return;
    }
    assert_eq!(cap.get_source(), source);
    cap.stop().await.expect("stop");
}

#[tokio::test]
async fn application_capture_without_window_fails() {
    if !WgcCapture::is_supported() {
        return;
    }
    // PID 0xFFFF_FFFF is never a live process on Windows.
    let mut cap = WgcCapture::new(CaptureSource::Application { pid: u32::MAX });
    assert!(matches!(cap.start().await, Err(OtomachiError::Device(_))));
}

#[test]
fn exe_matching_ignores_case_and_extension() {
    assert!(exe_matches("Game.EXE", "game"));
    assert!(exe_matches("game.exe", " GAME.exe "));
    assert!(!exe_matches("game2.exe", "game"));
}

#[test]
fn covers_requires_the_whole_monitor() {
    let r = |l, t, rr, b| RECT {
        left: l,
        top: t,
        right: rr,
        bottom: b,
    };
    let mon = r(0, 0, 1920, 1080);
    assert!(covers(r(0, 0, 1920, 1080), mon));
    assert!(covers(r(-8, -8, 1928, 1088), mon));
    assert!(!covers(r(0, 0, 1920, 1040), mon));
}

#[test]
fn copy_rows_without_padding() {
    let src: Vec<u8> = (0..24).collect(); // 3 rows of 8 bytes, pitch 8
    let mut dst = vec![0u8; 24];
    copy_pitched_rows(&src, 8, 8, 3, &mut dst).unwrap();
    assert_eq!(dst, src);
}

#[test]
fn copy_rows_skips_row_pitch_padding() {
    // Odd width 641 -> row = 2564 bytes, GPU pitch 2816 (padding 252 bytes).
    let (row, pitch, h) = (641 * 4, 2816, 3);
    let mut src = vec![0xEE; pitch * h]; // padding filled with garbage
    for y in 0..h {
        for x in 0..row {
            src[y * pitch + x] = (y * 31 + x) as u8;
        }
    }
    let mut dst = vec![0u8; row * h];
    copy_pitched_rows(&src, pitch, row, h, &mut dst).unwrap();
    for y in 0..h {
        for x in 0..row {
            assert_eq!(dst[y * row + x], (y * 31 + x) as u8, "row {y} byte {x}");
        }
    }
}

#[test]
fn copy_rows_accepts_short_last_row_source() {
    // Only RowPitch*(h-1) + row bytes are guaranteed to be readable.
    let (row, pitch, h) = (10, 16, 4);
    let src = vec![7u8; pitch * (h - 1) + row];
    let mut dst = vec![0u8; row * h];
    copy_pitched_rows(&src, pitch, row, h, &mut dst).unwrap();
    assert!(dst.iter().all(|&b| b == 7));
}

#[test]
fn copy_rows_rejects_bad_layout() {
    let src = vec![0u8; 64];
    let mut dst = vec![0u8; 16];
    // pitch smaller than a row
    assert!(copy_pitched_rows(&src, 4, 8, 2, &mut dst).is_err());
    // destination size does not match row * h
    assert!(copy_pitched_rows(&src, 8, 8, 3, &mut dst).is_err());
    // source too short for the last row
    let mut dst = vec![0u8; 16];
    assert!(copy_pitched_rows(&src[..10], 8, 8, 2, &mut dst).is_err());
}

#[test]
fn copy_rows_empty_is_ok() {
    let mut dst: Vec<u8> = Vec::new();
    copy_pitched_rows(&[], 0, 0, 0, &mut dst).unwrap();
}

#[test]
fn copy_stats_average() {
    let zero = CopyStats {
        frames: 0,
        total: Duration::ZERO,
    };
    assert_eq!(zero.average(), Duration::ZERO);
    let s = CopyStats {
        frames: 4,
        total: Duration::from_millis(10),
    };
    assert_eq!(s.average(), Duration::from_micros(2_500));
}

/// Pulls frames until `deadline`: (frames, frames with new content, timeouts).
async fn pull_frames(cap: &mut WgcCapture, deadline: Instant, recycle: bool) -> (u64, u64, u64) {
    let (mut frames, mut unique, mut timeouts) = (0u64, 0u64, 0u64);
    let mut previous: Option<Vec<u8>> = None;
    while Instant::now() < deadline {
        let frame = match cap.next_frame().await {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(_) => {
                timeouts += 1;
                continue;
            }
        };
        frames += 1;
        unique += u64::from(previous.as_deref() != Some(frame.data.as_slice()));
        if let Some(old) = previous.replace(frame.data)
            && recycle
        {
            cap.recycle_buffer(old);
        }
    }
    (frames, unique, timeouts)
}

/// Frame throughput and copy cost on the primary monitor over 3 s.
/// Run: `cargo test --release -p otomachi-capture-win -- --ignored --nocapture`.
/// Windows only delivers frames when the screen changes: animate something.
#[tokio::test]
#[ignore = "benchmark: needs an interactive desktop; run in --release"]
async fn bench_next_frame_monitor() {
    if !WgcCapture::is_supported() {
        eprintln!("SKIP: Windows Graphics Capture not supported");
        return;
    }
    let monitors = enumerate_monitors().expect("monitors");
    let m = monitors.iter().find(|m| m.primary).unwrap_or(&monitors[0]);
    let mut cap = WgcCapture::new(CaptureSource::Monitor {
        id: m.id,
        name: m.name.clone(),
    });
    cap.start().await.expect("start");

    // Phase 1 allocates a fresh buffer per frame; phase 2 hands each buffer
    // back with `recycle_buffer` (what the pipeline should do).
    for (label, recycle) in [("fresh buffers", false), ("recycled buffers", true)] {
        let before = cap.copy_stats();
        let started = Instant::now();
        let (frames, unique, timeouts) =
            pull_frames(&mut cap, started + Duration::from_secs(3), recycle).await;
        let secs = started.elapsed().as_secs_f64();
        let after = cap.copy_stats();
        let copied = after.frames - before.frames;
        let copy_total = after.total - before.total;
        let copy_avg_ms = if copied > 0 {
            copy_total.as_secs_f64() * 1000.0 / copied as f64
        } else {
            0.0
        };
        let size = cap.frame_size().unwrap_or((0, 0));
        eprintln!(
            "[{label}] monitor {}x{} ({}): {frames} frames in {secs:.2}s = {:.1} fps; \
             unique content {unique} ({:.1}/s); timeouts {timeouts}; \
             copy avg {copy_avg_ms:.3} ms over {copied} frames",
            size.0,
            size.1,
            m.name,
            frames as f64 / secs,
            unique as f64 / secs,
        );
    }
    cap.stop().await.expect("stop");
}

#[tokio::test]
async fn captures_real_monitor_frame() {
    if !WgcCapture::is_supported() {
        eprintln!("SKIP: Windows Graphics Capture not supported");
        return;
    }
    let monitors = enumerate_monitors().unwrap_or_default();
    let Some(m) = monitors.first() else {
        eprintln!("SKIP: no monitor (headless session)");
        return;
    };
    let mut cap = WgcCapture::new(CaptureSource::Monitor {
        id: m.id,
        name: m.name.clone(),
    });
    if let Err(e) = cap.start().await {
        eprintln!("SKIP: capture could not start: {e}");
        return;
    }
    assert_eq!(
        cap.get_source(),
        CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone()
        }
    );
    match cap.next_frame().await {
        Ok(Some(frame)) => {
            let (w, h) = cap.frame_size().expect("frame size");
            eprintln!("captured {w}x{h} frame ({} bytes)", frame.data.len());
            assert!(w > 0 && h > 0);
            assert_eq!(frame.data.len(), w as usize * h as usize * 4);
            assert!(!frame.meta.is_keyframe);
        }
        Ok(None) => panic!("capture ended unexpectedly"),
        Err(e) => {
            // A static desktop may legitimately produce no frame within the timeout.
            eprintln!("SKIP: no frame delivered: {e}");
        }
    }
    cap.stop().await.expect("stop");
    assert!(cap.next_frame().await.expect("after stop").is_none());
}

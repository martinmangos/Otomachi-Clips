//! `--diagnose-gpus`: what this PC's graphics cards are and what each one does
//! (ADR-054). A tester sends it: nothing about a PC is assumed from its brand.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use otomachi_capture::Capture;
use otomachi_capture_win::displays::{Connector, display_links};
use otomachi_capture_win::{WgcCapture, enumerate_monitors};
use otomachi_common::{AdapterId, CaptureSource, Codec};
use otomachi_encoder_win::{
    Adapter, EncoderOptions, EncoderSettings, MfVideoEncoder, gpu_pair, list_adapters,
    video_device, windows_build,
};

/// How long the first picture of a capture may take.
const FIRST_PICTURE: Duration = Duration::from_secs(4);

fn connector_name(connector: Connector) -> &'static str {
    match connector {
        Connector::Internal => "pantalla interna",
        Connector::DisplayPort => "DisplayPort",
        Connector::Hdmi => "HDMI",
        Connector::Other => "otra conexión",
    }
}

/// The adapters and screens, one line each: what the engine also keeps in its
/// log, so that a report of a failure carries how the PC is wired.
#[must_use]
pub(super) fn topology() -> Vec<String> {
    let adapters = list_adapters().unwrap_or_default();
    let pair = gpu_pair().ok().flatten();
    let name_of = |id: AdapterId| {
        adapters
            .iter()
            .find(|a| AdapterId::from(a.luid) == id)
            .map_or_else(|| id.to_string(), |a| a.name.clone())
    };
    let mut lines = Vec::new();
    for (index, adapter) in adapters.iter().enumerate() {
        let mut tags = Vec::new();
        if index == 0 {
            tags.push("la predeterminada de este programa");
        }
        if let Some(pair) = &pair {
            if pair.power_saving.luid == adapter.luid {
                tags.push("la de ahorro de energía de Windows");
            }
            if pair.high_performance.luid == adapter.luid {
                tags.push("la de alto rendimiento de Windows");
            }
        }
        lines.push(format!(
            "tarjeta {}: {adapter}, controlador {}{}",
            index + 1,
            adapter.driver.as_deref().unwrap_or("desconocido"),
            if tags.is_empty() {
                String::new()
            } else {
                format!(" ({})", tags.join(", "))
            }
        ));
    }
    let monitors = enumerate_monitors().unwrap_or_default();
    for link in display_links() {
        let shown = monitors
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&link.gdi_name));
        lines.push(format!(
            "pantalla {}: {} a {:.0} Hz, {}, la maneja {}{}",
            link.gdi_name,
            shown.map_or_else(
                || "tamaño desconocido".to_string(),
                |m| format!("{}×{}", m.width, m.height)
            ),
            link.refresh_hz,
            connector_name(link.connector),
            name_of(link.adapter),
            if shown.is_some_and(|m| m.primary) {
                ", principal"
            } else {
                ""
            }
        ));
    }
    lines
}

/// Whether a capture started on `adapter` shows a first picture, and how fast.
fn capture_test(adapter: AdapterId, monitor: u32) -> String {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return format!("no se pudo probar ({error})"),
    };
    let mut capture = WgcCapture::new(CaptureSource::Monitor {
        id: monitor,
        name: String::new(),
    });
    capture.use_adapter(Some(adapter));
    let started = Instant::now();
    let outcome = runtime.block_on(async {
        capture.start().await?;
        while started.elapsed() < FIRST_PICTURE {
            if capture.next_frame().await?.is_some() {
                return Ok(started.elapsed());
            }
        }
        Err(otomachi_common::OtomachiError::Capture(
            "ninguna imagen en 4 s".into(),
        ))
    });
    let _ = runtime.block_on(capture.stop());
    match outcome {
        Ok(took) => format!(
            "la captura funciona (primera imagen en {} ms)",
            took.as_millis()
        ),
        Err(error) => format!("la captura FALLA: {error}"),
    }
}

/// Some drivers register their name with a mis-encoded "®".
fn mend(name: &str) -> String {
    name.replace("Â®", "®")
}

/// Whether a hardware H.264 encoder opens on `adapter`.
fn encoder_test(adapter: &Adapter) -> String {
    let device = match video_device(Some(adapter.luid)) {
        Ok(device) => device,
        Err(error) => return format!("no se pudo abrir la tarjeta: {error}"),
    };
    let settings = EncoderSettings {
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8000,
        gop_frames: 60,
        codec: Codec::H264,
    };
    let options = EncoderOptions {
        device: Some(device),
        textures: false,
        hardware: true,
        software: false,
        ..EncoderOptions::default()
    };
    match MfVideoEncoder::open(settings, options) {
        Ok(encoder) if encoder.is_hardware() => {
            format!(
                "codificador de hardware H.264: {}",
                mend(encoder.backend_name())
            )
        }
        Ok(encoder) => format!(
            "solo codificador por software: {}",
            mend(encoder.backend_name())
        ),
        Err(error) => format!("sin codificador de hardware H.264 ({error})"),
    }
}

/// The report, as text.
#[must_use]
pub(super) fn report() -> String {
    let mut text = String::new();
    let _ = writeln!(text, "OtomachiClips: informe de tarjetas gráficas");
    let _ = writeln!(text, "Windows {}", windows_build());
    let _ = writeln!(text, "\nCómo está conectado este equipo");
    for line in topology() {
        let _ = writeln!(text, "  {line}");
    }
    let adapters = list_adapters().unwrap_or_default();
    let primary = enumerate_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| m.primary)
        .map(|m| m.id);
    let _ = writeln!(
        text,
        "\nPruebas en cada tarjeta (capturar la pantalla principal y abrir un codificador)"
    );
    for adapter in &adapters {
        let capture = primary.map_or_else(
            || "sin pantalla que capturar".to_string(),
            |monitor| capture_test(adapter.luid.into(), monitor),
        );
        let _ = writeln!(text, "  {}", adapter.name);
        let _ = writeln!(text, "    {capture}");
        let _ = writeln!(text, "    {}", encoder_test(adapter));
    }
    let _ = writeln!(
        text,
        "\nLos codificadores de cada tarjeta, en detalle: otomachi-engine --diagnose-encoders"
    );
    text
}

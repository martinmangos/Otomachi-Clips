//! The diagnostic report and its plain-text form, meant to be pasted back.

use std::fmt;

use otomachi_common::Codec;

use super::DiagnoseOptions;
use crate::adapter::Adapter;
use crate::inventory::EncoderInfo;
use crate::ladder::Route;
use crate::measure::Throughput;
use crate::settings::codec_label;

/// A route's measurement, or why it failed.
pub type Measurement = Result<Throughput, String>;

/// One route of one adapter.
#[derive(Debug, Clone)]
pub struct RouteReport {
    /// MFT name.
    pub backend: String,
    /// How frames were fed.
    pub route: Route,
    /// Whether Windows lists the MFT for this adapter.
    pub listed_for_adapter: bool,
    /// Macroblocks per second the driver declares, when it does.
    pub declared_macroblock_rate: Option<u32>,
    /// Throughput and bitrate, or the failure.
    pub result: Measurement,
}

/// Every route with a capture-like device on one adapter.
#[derive(Debug, Clone)]
pub struct DeviceReport {
    /// The adapter of the device.
    pub adapter: Adapter,
    /// Why no device could be created.
    pub error: Option<String>,
    /// Routes in ladder order.
    pub routes: Vec<RouteReport>,
}

impl DeviceReport {
    /// The route the engine would use with a capture device on this adapter.
    #[must_use]
    pub fn selected(&self) -> Option<&RouteReport> {
        self.routes.iter().find(|r| r.result.is_ok())
    }
}

/// One codec on every adapter.
#[derive(Debug, Clone)]
pub struct CodecReport {
    /// Codec measured.
    pub codec: Codec,
    /// MFTs Windows has registered, hardware first.
    pub registered: Vec<EncoderInfo>,
    /// Results per adapter.
    pub devices: Vec<DeviceReport>,
}

/// The result of [`super::diagnose`].
#[derive(Debug, Clone)]
pub struct Report {
    /// Windows version.
    pub windows: String,
    /// What was measured.
    pub options: DiagnoseOptions,
    /// Hardware adapters in DXGI order.
    pub adapters: Vec<Adapter>,
    /// Per adapter, the codecs Direct3D 12 says its video engine encodes
    /// (`None`: the driver does not say).
    pub declared_codecs: Vec<Option<Vec<Codec>>>,
    /// Adapter of a default D3D11 device: where the capture runs.
    pub default_adapter: Option<Adapter>,
    /// Results per codec.
    pub codecs: Vec<CodecReport>,
}

impl RouteReport {
    fn write(&self, f: &mut fmt::Formatter<'_>, fps: u32, selected: bool) -> fmt::Result {
        let mark = if selected { "->" } else { "  " };
        let listed = if self.listed_for_adapter {
            ", listed for this adapter"
        } else {
            ""
        };
        write!(f, "    {mark} {} [{}{listed}]: ", self.backend, self.route)?;
        match &self.result {
            Ok(Throughput {
                fps: measured,
                kbps,
            }) => {
                let verdict = if *measured >= f64::from(fps) {
                    "sustains"
                } else {
                    "TOO SLOW for"
                };
                write!(
                    f,
                    "OK, {measured:.0} fps ({verdict} {fps} fps), {kbps:.0} kbit/s"
                )?;
                if let Some(rate) = self.declared_macroblock_rate {
                    write!(f, "; driver declares {rate} macroblocks/s")?;
                }
                writeln!(f)
            }
            Err(error) => writeln!(f, "FAIL: {error}"),
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let o = &self.options;
        writeln!(f, "OtomachiClips encoder diagnostic (ADR-031)")?;
        writeln!(f, "Windows {}", self.windows)?;
        writeln!(
            f,
            "Test: {}x{} @ {} fps, target {} kbit/s, synthetic frames",
            o.width, o.height, o.fps, o.bitrate_kbps
        )?;
        for (i, adapter) in self.adapters.iter().enumerate() {
            let driver = adapter.driver.as_deref().unwrap_or("unknown");
            writeln!(f, "Adapter {i}: {adapter}, driver {driver}")?;
            match self.declared_codecs.get(i).and_then(Option::as_ref) {
                Some(codecs) => {
                    let labels: Vec<&str> = codecs.iter().map(|c| codec_label(*c)).collect();
                    writeln!(f, "  Direct3D 12 video encoding: {}", labels.join(", "))?;
                }
                None => writeln!(f, "  Direct3D 12 video encoding: not reported")?,
            }
        }
        match &self.default_adapter {
            Some(a) => writeln!(f, "Capture uses the default adapter: {a}")?,
            None => writeln!(f, "No default D3D11 adapter")?,
        }
        for codec in &self.codecs {
            writeln!(f, "\n== {}", codec_label(codec.codec))?;
            for e in &codec.registered {
                let kind = if e.hardware { "hardware" } else { "other" };
                writeln!(f, "  registered ({kind}): {}", e.name)?;
            }
            for device in &codec.devices {
                writeln!(f, "  Capture device on {}:", device.adapter.name)?;
                if let Some(error) = &device.error {
                    writeln!(f, "    FAIL: {error}")?;
                }
                if device.routes.is_empty() && device.error.is_none() {
                    writeln!(f, "    no route for this codec")?;
                }
                let selected = device.selected();
                for route in &device.routes {
                    let chosen = selected.is_some_and(|s| std::ptr::eq(s, route));
                    route.write(f, o.fps, chosen)?;
                }
            }
        }
        writeln!(f, "\n-> marks the route the engine would use.")?;
        writeln!(
            f,
            "System-memory figures exclude the CPU colour conversion the capture would also pay."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AdapterLuid;

    #[test]
    fn the_report_marks_the_first_working_route_and_slow_ones() {
        let adapter = Adapter {
            name: "GPU".into(),
            vendor_id: 0x8086,
            device_id: 1,
            luid: AdapterLuid { high: 0, low: 7 },
            driver: Some("1.2.3.4".into()),
        };
        let route = |backend: &str, result| RouteReport {
            backend: backend.into(),
            route: Route::HardwareTexture,
            listed_for_adapter: true,
            declared_macroblock_rate: None,
            result,
        };
        let slow = Throughput {
            fps: 17.0,
            kbps: 4800.0,
        };
        let device = DeviceReport {
            adapter: adapter.clone(),
            error: None,
            routes: vec![
                route("broken", Err("ActivateObject 0x8000FFFF".into())),
                route("slow", Ok(slow)),
            ],
        };
        assert_eq!(device.selected().map(|r| r.backend.as_str()), Some("slow"));
        let report = Report {
            windows: "10.0.1".into(),
            options: DiagnoseOptions::default(),
            adapters: vec![adapter],
            declared_codecs: vec![Some(vec![Codec::H264])],
            default_adapter: None,
            codecs: vec![CodecReport {
                codec: Codec::Av1,
                registered: Vec::new(),
                devices: vec![device],
            }],
        };
        let text = report.to_string();
        assert!(text.contains("FAIL: ActivateObject 0x8000FFFF"), "{text}");
        assert!(
            text.contains("-> slow") && text.contains("TOO SLOW"),
            "{text}"
        );
        assert!(text.contains("LUID 00000000:00000007"), "{text}");
        assert!(text.contains("Direct3D 12 video encoding: H.264"), "{text}");
    }
}

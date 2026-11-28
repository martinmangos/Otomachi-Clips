//! What a probe run says: duplicates, missing frames, holes and delivery delay.

use std::io::Write;
use std::path::Path;

use serde::Serialize;

use crate::probe::Delivery;
use otomachi_gpu_workload::metrics::{self, Distribution};

/// A gap between stamps this long is listed on its own, in milliseconds.
const HOLE_MS: f64 = 50.0;

#[derive(Debug, Serialize)]
pub struct Hole {
    /// Seconds after the first delivery.
    pub at_s: f64,
    pub ms: f64,
    /// Workload frames that never arrived across it.
    pub missed: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub deliveries: usize,
    pub seconds: f64,
    pub unreadable: usize,
    /// Deliveries carrying the same workload frame as the one before.
    pub same_picture: usize,
    /// Of those, with no changed pixels or fewer than 1 % of the picture's.
    pub same_picture_small_change: usize,
    pub missed_frames: u64,
    pub out_of_order: usize,
    pub stamp_gap_ms: Distribution,
    /// Receipt minus stamp.
    pub delay_ms: Distribution,
    /// Stamp minus the end of the workload's `Present`, with a frame log.
    pub present_to_stamp_ms: Option<Distribution>,
    pub holes: Vec<Hole>,
}

const fn to_ms(ticks: i64) -> f64 {
    ticks as f64 / 10_000.0
}

/// `presents` maps a workload frame to the end of its `Present`, in ticks.
pub fn summarize(
    deliveries: &[Delivery],
    picture_pixels: u64,
    presents: Option<&std::collections::HashMap<u32, i64>>,
) -> Summary {
    let mut summary = Summary {
        deliveries: deliveries.len(),
        seconds: deliveries
            .first()
            .zip(deliveries.last())
            .map_or(0.0, |(a, b)| to_ms(b.stamp - a.stamp) / 1000.0),
        unreadable: deliveries.iter().filter(|d| d.frame.is_none()).count(),
        ..Summary::default()
    };
    let gaps: Vec<f64> = deliveries
        .windows(2)
        .map(|w| to_ms(w[1].stamp - w[0].stamp))
        .collect();
    summary.stamp_gap_ms = metrics::distribution(&gaps);
    let delays: Vec<f64> = deliveries
        .iter()
        .map(|d| to_ms(d.arrival - d.stamp))
        .collect();
    summary.delay_ms = metrics::distribution(&delays);
    summary.present_to_stamp_ms = presents.map(|presents| {
        let lags: Vec<f64> = deliveries
            .iter()
            .filter_map(|d| {
                d.frame
                    .and_then(|f| presents.get(&f))
                    .map(|p| to_ms(d.stamp - p))
            })
            .collect();
        metrics::distribution(&lags)
    });
    let mut last: Option<u32> = None;
    let start = deliveries.first().map_or(0, |d| d.stamp);
    let mut previous_stamp = None;
    for delivery in deliveries {
        let mut missed = 0;
        if let Some(frame) = delivery.frame {
            match last {
                Some(before) if frame == before => {
                    summary.same_picture += 1;
                    let small = delivery
                        .dirty
                        .is_some_and(|(_, pixels)| pixels * 100 < picture_pixels);
                    summary.same_picture_small_change += usize::from(small);
                }
                Some(before) if frame < before => summary.out_of_order += 1,
                Some(before) => missed = frame - before - 1,
                None => {}
            }
            last = Some(last.map_or(frame, |before| before.max(frame)));
        }
        summary.missed_frames += u64::from(missed);
        if let Some(before) = previous_stamp.replace(delivery.stamp) {
            let ms = to_ms(delivery.stamp - before);
            if ms > HOLE_MS {
                summary.holes.push(Hole {
                    at_s: to_ms(before - start) / 1000.0,
                    ms,
                    missed,
                });
            }
        }
    }
    summary
}

pub fn write_csv(path: &Path, deliveries: &[Delivery]) -> std::io::Result<()> {
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(out, "stamp,arrival,frame,dirty_rects,dirty_pixels")?;
    for d in deliveries {
        let frame = d.frame.map_or_else(String::new, |f| f.to_string());
        let (rects, pixels) = d
            .dirty
            .map_or_else(Default::default, |(r, p)| (r.to_string(), p.to_string()));
        writeln!(out, "{},{},{frame},{rects},{pixels}", d.stamp, d.arrival)?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delivery(ms: i64, frame: u32, dirty: u64) -> Delivery {
        Delivery {
            stamp: ms * 10_000,
            arrival: ms * 10_000 + 5_000,
            frame: Some(frame),
            dirty: Some((1, dirty)),
        }
    }

    #[test]
    fn same_pictures_missing_frames_and_holes_are_told_apart() {
        let all = 1_000_000;
        let deliveries = [
            delivery(0, 10, all),
            delivery(16, 11, all),
            // The same picture again, only a few pixels changed (a cursor).
            delivery(22, 11, 500),
            delivery(50, 13, all),
            // 150 ms without deliveries: frames 14 to 21 never arrived.
            delivery(200, 22, all),
            delivery(216, 21, all),
        ];
        let presents = [(11, 130_000)].into_iter().collect();
        let s = summarize(&deliveries, all, Some(&presents));
        assert_eq!((s.same_picture, s.same_picture_small_change), (1, 1));
        assert_eq!((s.missed_frames, s.out_of_order), (9, 1));
        assert_eq!(s.holes.len(), 1);
        assert_eq!(s.holes[0].missed, 8);
        assert!((s.holes[0].ms - 150.0).abs() < 1e-9);
        // Frame 11 was stamped at 16 ms and 22 ms, 13 ms after its present.
        assert!(s.present_to_stamp_ms.is_some_and(|d| d.max >= 3.0));
        assert!((s.delay_ms.median - 0.5).abs() < 1e-9);
    }
}

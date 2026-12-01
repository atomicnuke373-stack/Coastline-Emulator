//! Bounded rendering-correctness telemetry, separate from frame-time measurements.
//!
//! Counters describe observed fallback paths, not an image-quality score. GPU
//! faults are reported when their readback is examined, which may be later than
//! the dispatch that caused them. A zero count does not prove rendering parity.

use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Event {
    PlacedTextureUavNull,
    PlacedTextureSrvNull,
    IncompatibleFormatCopy,
    LateDepthConversion,
    MemoryFaultEntries,
    MemoryPagesRefused,
    RtSizeRequestsRecorded,
    NoPipelineSelected,
    PipelineIntentionallyOmitted,
    PipelineDiagnosticSkip,
    PipelineStillPending,
    ShaderTranslationFailed,
    PipelineBuildRefused,
    OtherOperationRefused,
    TextureConversionFailed,
}

const N: usize = Event::TextureConversionFailed as usize + 1;
const NAMES: [&str; N] = [
    "placed_texture_uav_null",
    "placed_texture_srv_null",
    "incompatible_format_copies",
    "late_depth_conversions",
    "memory_fault_entries_observed",
    "memory_pages_refused",
    "rt_size_requests_recorded",
    "draw_dispatch_no_pipeline",
    "draw_dispatch_intentionally_omitted",
    "draw_dispatch_diagnostic_skip",
    "draw_dispatch_pipeline_pending",
    "draw_dispatch_shader_translation_failed",
    "draw_dispatch_pipeline_refused",
    "other_operation_refusals",
    "texture_conversion_failures",
];
static COUNTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

/// No allocation, resource traversal, GPU query or synchronization is added.
pub(crate) fn record(event: Event, count: u64) {
    COUNTS[event as usize].fetch_add(count, Relaxed);
}

pub(crate) fn snapshot() -> [u64; N] {
    COUNTS.each_ref().map(|value| value.load(Relaxed))
}

pub(crate) struct HealthLog<W> {
    writer: W,
    start: Instant,
    previous: [u64; N],
    line: Vec<u8>,
}

impl<W: Write> HealthLog<W> {
    fn new(mut writer: W, now: Instant) -> io::Result<Self> {
        write!(writer, "schema_version,frame,elapsed_ms")?;
        for name in NAMES {
            write!(writer, ",{name}")?;
        }
        writeln!(writer)?;
        Ok(Self { writer, start: now, previous: [0; N], line: Vec::with_capacity(384) })
    }

    /// Per-present deltas; the first row includes events before first present.
    /// These are host observations between presents, not exact GPU attribution.
    pub(crate) fn present(&mut self, frame: u64, now: Instant, counts: [u64; N]) -> io::Result<()> {
        self.line.clear();
        write!(self.line, "2,{frame},{:.3}", now.duration_since(self.start).as_secs_f64() * 1000.0)?;
        for (count, previous) in counts.iter().zip(self.previous) {
            write!(self.line, ",{}", count.wrapping_sub(previous))?;
        }
        writeln!(self.line)?;
        self.writer.write_all(&self.line)?;
        self.previous = counts;
        Ok(())
    }
}

/// An explicit path, or `1` for render-health.csv in the configured cache.
#[cfg(windows)]
pub(crate) fn open(now: Instant) -> Option<HealthLog<std::fs::File>> {
    let value = std::env::var_os("VICTORY_RENDER_HEALTH_LOG").filter(|v| !v.is_empty() && v != "0")?;
    let path = if value == "1" {
        std::env::var_os("VICTORY_CACHE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("render-health.csv")
    } else {
        value.into()
    };
    match std::fs::File::create(&path).and_then(|file| HealthLog::new(file, now)) {
        Ok(log) => Some(log),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "could not open rendering health log");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn startup_events_and_later_present_deltas_are_not_lost_or_counted_twice() {
        let now = Instant::now();
        let mut log = HealthLog::new(Vec::new(), now).unwrap();
        let mut first = [0; N];
        first[..7].copy_from_slice(&[3, 1, 0, 2, 5, 0, 7]);
        let mut second = first;
        second[..7].copy_from_slice(&[3, 2, 1, 2, 9, 0, 7]);
        log.present(10, now, first).unwrap();
        log.present(11, now + Duration::from_millis(33), second).unwrap();
        log.present(12, now + Duration::from_millis(67), second).unwrap();
        let text = String::from_utf8(log.writer).unwrap();
        let rows: Vec<_> = text.lines().collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1], "2,10,0.000,3,1,0,2,5,0,7,0,0,0,0,0,0,0,0");
        assert_eq!(rows[2], "2,11,33.000,0,1,1,0,4,0,0,0,0,0,0,0,0,0,0");
        assert_eq!(rows[3], "2,12,67.000,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0");
        assert!(rows.iter().all(|row| row.split(',').count() == N + 3));
    }

    #[test]
    fn distinct_drop_reasons_keep_their_names_and_independent_deltas() {
        let now = Instant::now();
        let mut log = HealthLog::new(Vec::new(), now).unwrap();
        let mut counts = [0; N];
        for (event, count) in [
            (Event::NoPipelineSelected, 2),
            (Event::PipelineIntentionallyOmitted, 3),
            (Event::PipelineDiagnosticSkip, 5),
            (Event::PipelineStillPending, 7),
            (Event::ShaderTranslationFailed, 11),
            (Event::PipelineBuildRefused, 13),
            (Event::OtherOperationRefused, 17),
            (Event::TextureConversionFailed, 19),
        ] {
            counts[event as usize] = count;
        }
        log.present(1, now, counts).unwrap();
        counts[Event::PipelineStillPending as usize] += 1;
        log.present(2, now + Duration::from_millis(10), counts).unwrap();
        let text = String::from_utf8(log.writer).unwrap();
        let rows: Vec<Vec<&str>> = text.lines().map(|row| row.split(',').collect()).collect();
        for (name, first, second) in [
            ("draw_dispatch_no_pipeline", "2", "0"),
            ("draw_dispatch_intentionally_omitted", "3", "0"),
            ("draw_dispatch_diagnostic_skip", "5", "0"),
            ("draw_dispatch_pipeline_pending", "7", "1"),
            ("draw_dispatch_shader_translation_failed", "11", "0"),
            ("draw_dispatch_pipeline_refused", "13", "0"),
            ("other_operation_refusals", "17", "0"),
            ("texture_conversion_failures", "19", "0"),
        ] {
            let column = rows[0].iter().position(|value| *value == name).unwrap();
            assert_eq!(rows[1][column], first);
            assert_eq!(rows[2][column], second);
        }
    }

    #[test]
    fn a_failed_write_keeps_unreported_counts_pending() {
        struct Sink { fail: bool }
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.fail { Err(io::Error::other("fixture")) } else { Ok(bytes.len()) }
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        let now = Instant::now();
        let mut log = HealthLog::new(Sink { fail: false }, now).unwrap();
        log.writer.fail = true;
        assert!(log.present(1, now, [1; N]).is_err());
        assert_eq!(log.previous, [0; N]);
    }
}

//! Optional per-present measurements for comparisons in the launcher.
//! Each record is assembled in memory and written to the OS file cache in one
//! call. No userspace batch is lost when the title terminates with ExitProcess.

use std::io::{self, Write};
use std::time::{Duration, Instant};

/// Open an optional diagnostic stream. `=1` uses the configured cache folder.
pub(crate) fn open(name: &str, header: Option<&str>) -> Option<std::fs::File> {
    let value = std::env::var_os(name).filter(|v| !v.is_empty() && v != "0")?;
    let path = if value == "1" {
        let root = std::env::var_os("VICTORY_CACHE_DIR")
            .map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        root.join(if name == "VICTORY_FRAME_LOG" { "frames.csv" } else { "frametime.csv" })
    } else { value.into() };
    let result = std::fs::File::create(&path).and_then(|mut file| {
        if let Some(header) = header { file.write_all(header.as_bytes())?; }
        Ok(file)
    });
    match result {
        Ok(file) => Some(file),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "could not open frame log");
            None
        }
    }
}

const HEADER: &[u8] = b"frame,elapsed_ms,frame_ms,cpu_prepare_ms,submit_wait_ms,copyback_ms,copyback_bytes,draws,heap_upload_bytes,heap_slots_due,guest_frame_wait_ms,dxgi_present_ms,swap_resize_ms,swap_resize_attempts,pipeline_wait_ms\n";

/// Cumulative work recorded by all rendering threads. The final gauge is
/// the last observed queue depth (work counters may overlap in wall time).
#[derive(Clone, Copy, Default)]
pub(crate) struct Sample {
    pub cpu_prepare_us: u64,
    pub submit_wait_us: u64,
    pub copyback_us: u64,
    pub copyback_bytes: u64,
    pub draws: u64,
    pub heap_upload_bytes: u64,
    pub heap_slots_due: u64,
    pub guest_wait_us: u64,
    /// Duration of this frame's successful DXGI Present call.
    pub present_us: u64,
    pub resize_us: u64,
    pub resize_attempts: u64,
    pub pipeline_wait_us: u64,
}

/// Measurements between completed successful presents. Both the summary and
/// individual rows use the same timestamp taken immediately after DXGI returns.
pub(crate) struct PresentWindow {
    start: Instant,
    previous: Instant,
    count: u32,
    max: Duration,
}

impl PresentWindow {
    pub(crate) fn new(now: Instant) -> Self {
        Self { start: now, previous: now, count: 0, max: Duration::ZERO }
    }

    pub(crate) fn record(&mut self, now: Instant) -> Option<(Duration, u32, Duration)> {
        let interval = now.duration_since(self.previous);
        self.previous = now;
        self.max = self.max.max(interval);
        self.count += 1;
        let elapsed = now.duration_since(self.start);
        if elapsed < Duration::from_secs(1) { return None; }
        let result = (elapsed, self.count, self.max);
        *self = Self::new(now);
        Some(result)
    }
}

pub(crate) struct FrameLog<W> {
    writer: W,
    line: Vec<u8>,
    first: Option<Instant>,
    previous: Option<(Instant, Sample)>,
}

impl<W: Write> FrameLog<W> {
    pub(crate) fn new(mut writer: W) -> io::Result<Self> {
        writer.write_all(HEADER)?;
        Ok(Self { writer, line: Vec::with_capacity(192), first: None, previous: None })
    }

    pub(crate) fn present(&mut self, now: Instant, frame: u64, sample: Sample) -> io::Result<()> {
        let first = *self.first.get_or_insert(now);
        let Some((before, prior)) = self.previous.replace((now, sample)) else {
            return Ok(());
        };
        self.line.clear();
        writeln!(
            self.line,
            "{},{:.3},{:.3},{:.3},{:.3},{:.3},{},{},{},{},{:.3},{:.3},{:.3},{},{:.3}",
            frame,
            now.duration_since(first).as_secs_f64() * 1000.0,
            now.duration_since(before).as_secs_f64() * 1000.0,
            sample.cpu_prepare_us.wrapping_sub(prior.cpu_prepare_us) as f64 / 1000.0,
            sample.submit_wait_us.wrapping_sub(prior.submit_wait_us) as f64 / 1000.0,
            sample.copyback_us.wrapping_sub(prior.copyback_us) as f64 / 1000.0,
            sample.copyback_bytes.wrapping_sub(prior.copyback_bytes),
            sample.draws.wrapping_sub(prior.draws),
            sample.heap_upload_bytes.wrapping_sub(prior.heap_upload_bytes),
            sample.heap_slots_due,
            sample.guest_wait_us.wrapping_sub(prior.guest_wait_us) as f64 / 1000.0,
            sample.present_us as f64 / 1000.0,
            sample.resize_us.wrapping_sub(prior.resize_us) as f64 / 1000.0,
            sample.resize_attempts.wrapping_sub(prior.resize_attempts),
            sample.pipeline_wait_us.wrapping_sub(prior.pipeline_wait_us) as f64 / 1000.0,
        )?;
        self.writer.write_all(&self.line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sixty_and_thirty_hz_windows_share_the_boundary_and_keep_one_long_stall() {
        let start = Instant::now();
        let mut window = PresentWindow::new(start);
        let mut last = start;
        for frames in [60, 30, 60] {
            let since = last;
            for i in 1..=frames {
                last = since + Duration::from_nanos(1_000_000_000 * i / frames);
                let result = window.record(last);
                if i == frames {
                    let (elapsed, count, max) = result.unwrap();
                    assert_eq!(elapsed, Duration::from_secs(1));
                    assert_eq!(u64::from(count), frames);
                    assert_eq!(max.as_nanos(), u128::from(1_000_000_000u64.div_ceil(frames)));
                } else { assert!(result.is_none()); }
            }
        }
        let gap = Duration::from_millis(1250);
        assert_eq!(window.record(last + gap), Some((gap, 1, gap)));
    }

    #[test]
    fn two_intervals_keep_the_hitch_and_independent_work_deltas() {
        let start = Instant::now();
        let mut log = FrameLog::new(Vec::new()).unwrap();
        let initial = Sample { cpu_prepare_us: 9000, draws: 100, ..Sample::default() };
        log.present(start, 8, initial).unwrap();
        assert_eq!(log.writer, HEADER);
        let second = Sample {
            cpu_prepare_us: 13_000,
            submit_wait_us: 2500,
            copyback_us: 600,
            copyback_bytes: 42,
            draws: 104,
            heap_upload_bytes: 100,
            heap_slots_due: 5, guest_wait_us: 3200, present_us: 175, resize_us: 0, resize_attempts: 0,
            pipeline_wait_us: 900,
        };
        log.present(start + Duration::from_millis(16), 9, second).unwrap();
        let third = Sample { draws: 105, heap_slots_due: 2, guest_wait_us: 3590, present_us: 1280, resize_us: 13811, resize_attempts: 2, ..second };
        log.present(start + Duration::from_millis(216), 10, third).unwrap();
        let rows = std::str::from_utf8(&log.writer[HEADER.len()..]).unwrap();
        assert_eq!(rows, "9,16.000,16.000,4.000,2.500,0.600,42,4,100,5,3.200,0.175,0.000,0,0.900\n10,216.000,200.000,0.000,0.000,0.000,0,1,0,2,0.390,1.280,13.811,2,0.000\n");
    }
}

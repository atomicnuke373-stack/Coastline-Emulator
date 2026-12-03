//! Sample owner accounting off the render thread after a user changes a
//! marker file at a repeatable camera position and waits for the scene to settle.
//! `VICTORY_MEMORY_CHECKPOINT_FILE` names the marker. Set `VICTORY_LOG=info`
//! and replace its contents with a different short identifier for each sample.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Once, OnceLock};
use std::time::Duration;

const MARKER_LIMIT: usize = 64;
static FRAME: AtomicU64 = AtomicU64::new(0);

fn marker_path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var_os("VICTORY_MEMORY_CHECKPOINT_FILE")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    })
    .as_ref()
}

pub(super) fn enabled() -> bool {
    marker_path().is_some()
}

pub(super) fn presented(frame: u64) {
    let Some(path) = marker_path() else { return };
    FRAME.store(frame, Relaxed);
    static START: Once = Once::new();
    START.call_once(|| {
        let worker = std::thread::Builder::new()
            .name("memory-checkpoint".into())
            .spawn(move || {
                let mut last = String::new();
                let mut bytes = Vec::with_capacity(MARKER_LIMIT + 1);
                loop {
                    bytes.clear();
                    if let Ok(file) = File::open(path)
                        && file
                            .take(MARKER_LIMIT as u64 + 1)
                            .read_to_end(&mut bytes)
                            .is_ok()
                        && let Some(label) = marker(&bytes)
                        && label != last
                    {
                        sample(label, FRAME.load(Relaxed));
                        label.clone_into(&mut last);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        if let Err(error) = worker {
            tracing::warn!(%error, "could not start the memory checkpoint sampler");
        }
    });
}

fn marker(bytes: &[u8]) -> Option<&str> {
    if bytes.len() > MARKER_LIMIT {
        return None;
    }
    let label = std::str::from_utf8(bytes).ok()?.trim();
    (!label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    .then_some(label)
}

struct SystemMemory {
    physical_free: u64,
    commit: u64,
    commit_limit: u64,
}

fn system_memory() -> Option<SystemMemory> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    let mut info = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: valid writable structure and matching size.
    (unsafe { K32GetPerformanceInfo(&mut info, info.cb) } != 0).then(|| {
        let page_size = info.PageSize as u64;
        SystemMemory {
            physical_free: info.PhysicalAvailable as u64 * page_size,
            commit: info.CommitTotal as u64 * page_size,
            commit_limit: info.CommitLimit as u64 * page_size,
        }
    })
}

fn sample(label: &str, frame: u64) {
    let (resident, private_commit) = crate::copystat::process_memory();
    let system = system_memory();
    let (begun, completed) = super::submissions();
    let sections = crate::inplace::checkpoint_sections();
    let ([shared_pending, mapped_pending], idle) = super::send::checkpoint_memory();
    let exact_views = crate::shadow::checkpoint_exact_views();
    tracing::info!(
        checkpoint = label,
        frame,
        private_commit_bytes = private_commit,
        resident_bytes = resident,
        system_physical_free_bytes = ?system.as_ref().map(|m| m.physical_free),
        system_commit_bytes = ?system.as_ref().map(|m| m.commit),
        system_commit_limit_bytes = ?system.as_ref().map(|m| m.commit_limit),
        submissions_begun = begun,
        submissions_completed = completed,
        guest_section_view_span_bytes = ?sections.map(|s| s.0),
        guest_section_unique_64k_coverage_bytes = ?sections.map(|s| s.1),
        host_buffer_mirror_span_bytes = crate::shadow::live_span_bytes(),
        cached_exact_views = ?exact_views.map(|v| v.0),
        cached_exact_view_span_bytes = ?exact_views.map(|v| v.1),
        exact_idle_retired_bytes = crate::shadow::EXACT_IDLE_RETIRED_BYTES.load(Relaxed),
        live_host_textures = crate::resource::HOST_TEXTURES[0].load(Relaxed),
        live_host_texture_bytes = crate::resource::HOST_TEXTURES[1].load(Relaxed),
        live_host_texture_tile_bytes = crate::tiles::STATS[2].load(Relaxed),
        live_texture_staging_bytes = crate::texture::live_staging_bytes(),
        list_idle_scratch_bytes = super::ALIVE[4].load(Relaxed),
        submission_upload_shared_pending_bytes = shared_pending,
        submission_upload_mapped_pending_bytes = mapped_pending,
        submission_upload_shared_idle_bytes = ?idle.map(|s| s[0]),
        submission_upload_mapped_idle_bytes = ?idle.map(|s| s[1]),
        submission_pressure_trim = super::send::pressure_trim(),
        "memory checkpoint by owner"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_accepts_a_single_bounded_label() {
        assert_eq!(marker(b" house-door.02\r\n"), Some("house-door.02"));
        assert_eq!(marker(b""), None);
        assert_eq!(marker(b"house\ndoor"), None);
        assert_eq!(marker(b"\xff"), None);
        assert_eq!(marker(&[b'x'; MARKER_LIMIT + 1]), None);
    }
}

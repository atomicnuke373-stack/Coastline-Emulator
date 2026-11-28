//! Sampled command timings, adapted from Neptune_VI's 6cc42d5 idea.
//! `VICTORY_GPU_TIME=1`, optional `VICTORY_GPU_TIME_EVERY` (default 30).
//! Uses existing command labels without enabling DRED or adding fence waits.
//! Results are read only at HostList::reset, after all its submissions finish.
//! This measures intervals between markers, including intervening unmarked
//! work, not isolated shader execution. Coverage is sampled and bounded.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

const CAP: u32 = 1024;
const MAX_HEAPS: usize = 64;
const MAX_KEYS: usize = 512;
type Heap = (ID3D12QueryHeap, ID3D12Resource);
static POOL: Mutex<(usize, Vec<Heap>)> = Mutex::new((0, Vec::new()));

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_TIME").is_some_and(|v| v == "1"))
}

fn every() -> u64 {
    static EVERY: OnceLock<u64> = OnceLock::new();
    *EVERY.get_or_init(|| {
        std::env::var("VICTORY_GPU_TIME_EVERY")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&n| n > 0)
            .unwrap_or(30)
    })
}

fn take() -> Option<Heap> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(heap) = pool.1.pop() {
        return Some(heap);
    }
    if pool.0 >= MAX_HEAPS {
        return None;
    }
    let device = &crate::host::host()?.device;
    let mut query = None;
    let mut back: Option<ID3D12Resource> = None;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(CAP) * 8,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: new timestamp heap and matching readback allocation.
    unsafe {
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: CAP,
                    NodeMask: 0,
                },
                &mut query,
            )
            .ok()?;
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut back,
            )
            .ok()?;
    }
    let heap = (query?, back?);
    pool.0 += 1;
    Some(heap)
}

#[derive(Default)]
pub(crate) struct ListProf {
    decided: bool,
    heap: Option<Heap>,
    keys: Vec<String>,
    ended: bool,
    resolved: bool,
}

impl ListProf {
    pub(crate) fn wants(&mut self, list: &ID3D12GraphicsCommandList) -> bool {
        if !self.decided {
            self.decided = true;
            // Host lists run on the direct queue. Other queue types need
            // their own clock frequency and are deliberately not sampled.
            if !crate::frame::current().is_multiple_of(every())
                || unsafe { list.GetType() } != D3D12_COMMAND_LIST_TYPE_DIRECT
            {
                return false;
            }
            self.heap = take();
            if let Some((_, back)) = &self.heap {
                let mut data = std::ptr::null_mut();
                // SAFETY: a new heap, or one returned after its list's fence.
                // Clear every slot so abandoned recordings cannot report
                // stale timestamps from a previous use of this allocation.
                unsafe {
                    if back
                        .Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut data))
                        .is_err()
                    {
                        self.release();
                        return false;
                    }
                    data.cast::<u64>().write_bytes(0, CAP as usize);
                    back.Unmap(
                        0,
                        Some(&D3D12_RANGE {
                            Begin: 0,
                            End: CAP as usize * 8,
                        }),
                    );
                }
            }
        }
        if self.keys.len() as u32 == CAP - 1 {
            // End coverage here, rather than charging the entire unmeasured
            // tail of a large list to its last sampled command.
            self.end(list);
            return false;
        }
        self.heap.is_some() && !self.ended
    }

    pub(crate) fn stamp(&mut self, list: &ID3D12GraphicsCommandList, label: &str) {
        let Some((heap, _)) = &self.heap else {
            return;
        };
        // SAFETY: wants checked the capacity and the list is recording.
        unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, self.keys.len() as u32) };
        self.keys.push(command_key(label));
    }

    fn end(&mut self, list: &ID3D12GraphicsCommandList) {
        if self.ended || self.keys.is_empty() {
            return;
        }
        if let Some((heap, _)) = &self.heap {
            // SAFETY: one terminal slot is reserved, the list is recording.
            unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, self.keys.len() as u32) };
            self.ended = true;
        }
    }

    pub(crate) fn close(&mut self, list: &ID3D12GraphicsCommandList) {
        self.end(list);
        if self.ended && !self.resolved {
            let (heap, back) = self.heap.as_ref().unwrap();
            // SAFETY: every query being resolved was recorded on this list.
            unsafe {
                list.ResolveQueryData(
                    heap,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    0,
                    self.keys.len() as u32 + 1,
                    back,
                    0,
                )
            };
            self.resolved = true;
        }
    }

    pub(crate) fn reset(&mut self) {
        if self.resolved {
            if let Some((_, back)) = &self.heap {
                let mut data = std::ptr::null_mut();
                let range = D3D12_RANGE {
                    Begin: 0,
                    End: (self.keys.len() + 1) * 8,
                };
                // SAFETY: HostList::reset is called after its last fence.
                unsafe {
                    if back.Map(0, Some(&range), Some(&mut data)).is_ok() {
                        let stamps =
                            std::slice::from_raw_parts(data.cast::<u64>(), self.keys.len() + 1);
                        if let Some(frequency) =
                            crate::host::host().and_then(|h| h.queue().GetTimestampFrequency().ok())
                        {
                            report(&self.keys, stamps, frequency);
                        }
                        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                    }
                }
            }
        }
        self.release();
        *self = Self::default();
    }

    fn release(&mut self) {
        if let Some(heap) = self.heap.take() {
            POOL.lock().unwrap_or_else(|e| e.into_inner()).1.push(heap);
        }
    }
}

impl Drop for ListProf {
    fn drop(&mut self) {
        // Do not recycle from destruction: only reset has the explicit
        // all-submissions-completed contract. D3D owns destruction safety.
        if self.heap.take().is_some() {
            POOL.lock().unwrap_or_else(|e| e.into_inner()).0 -= 1;
        }
    }
}

#[derive(Default)]
struct Aggregate {
    since: Option<Instant>,
    keys: HashMap<String, (f64, u64)>,
    lists: u64,
}
static AGG: Mutex<Option<Aggregate>> = Mutex::new(None);

fn interval(a: u64, b: u64, frequency: u64) -> Option<f64> {
    (a != 0 && b >= a && frequency != 0).then(|| (b - a) as f64 * 1000.0 / frequency as f64)
}

/// Group pipeline work by operation and shader hashes, not transient
/// resource addresses or draw counts that would exhaust the key budget.
fn command_key(label: &str) -> String {
    if let Some(start) = label.find('[') {
        let tail = &label[start + 1..];
        if (tail.starts_with("compute ")
            || tail.starts_with("vertex ")
            || tail.starts_with("mesh "))
            && let Some(end) = tail.find(']')
        {
            let words: Vec<_> = label.split_whitespace().take(3).collect();
            let kind = if words.first() == Some(&"indirect") {
                words.join(" ")
            } else {
                words.first().copied().unwrap_or("command").to_owned()
            };
            return format!("{kind} [{}]", &tail[..end]);
        }
    }
    // Our copies/uploads have no shader key. Bound their category instead
    // of retaining per-resource pointer text in the aggregation map.
    label
        .split_whitespace()
        .take(3)
        .map(|word| {
            if word.starts_with("0x") {
                "<resource>"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(256)
        .collect()
}

fn report(keys: &[String], stamps: &[u64], frequency: u64) {
    if stamps.first() == Some(&0) {
        return;
    }
    let mut guard = AGG.lock().unwrap_or_else(|e| e.into_inner());
    let agg = guard.get_or_insert_with(Aggregate::default);
    agg.lists += 1;
    for (key, pair) in keys.iter().zip(stamps.windows(2)) {
        let Some(ms) = interval(pair[0], pair[1], frequency) else {
            continue;
        };
        // Keep this one fixed category visible even when a busy scene has
        // exhausted the shader-key budget. It adds at most one entry.
        let key = if agg.keys.len() < MAX_KEYS || agg.keys.contains_key(key) || key == "DLSS Super Resolution" {
            key.as_str()
        } else {
            "other commands (key cap)"
        };
        let entry = agg.keys.entry(key.to_owned()).or_default();
        entry.0 += ms;
        entry.1 += 1;
    }
    if agg.since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(5) {
        return;
    }
    let mut rows: Vec<_> = agg.keys.drain().collect();
    rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    tracing::info!(
        "sampled GPU intervals: {} completed lists, {:.3} ms total; partial command coverage, not frame time",
        agg.lists,
        rows.iter().map(|r| r.1.0).sum::<f64>()
    );
    for (_, (key, (ms, calls))) in rows.into_iter().enumerate().filter(|(i, (key, _))| *i < 20 || key == "DLSS Super Resolution") {
        tracing::info!("sampled GPU command: {ms:.3} ms across {calls} intervals: {key}");
    }
    agg.lists = 0;
    agg.since = Some(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_keys_group_addresses_but_keep_shader_identity() {
        assert_eq!(
            command_key("indirect kind 2 max 1 at 0x123 [compute abc] | table 0x456"),
            "indirect kind 2 [compute abc]"
        );
        assert_eq!(
            command_key("dispatch 2x1x1 [compute abc] | table 0x456"),
            command_key("dispatch 8x1x1 [compute abc] | table 0x789")
        );
        assert_ne!(
            command_key("dispatch 2x1x1 [compute abc]"),
            command_key("dispatch 2x1x1 [compute def]")
        );
        assert_eq!(
            command_key("texture upload 0x123 (width 128)"),
            "texture upload <resource>"
        );
    }
    #[test]
    fn abandoned_and_invalid_timestamp_pairs_are_ignored() {
        assert_eq!(interval(0, 500, 1000), None);
        assert_eq!(interval(500, 0, 1000), None);
        assert_eq!(interval(500, 400, 1000), None);
        assert_eq!(interval(500, 600, 0), None);
        assert_eq!(interval(500, 600, 1000), Some(100.0));
    }
}

//! What goes up to copies in the card's memory goes up as it was when its
//! submission was prepared (`VICTORY_SEND_OWN`, on by default; `0`: as
//! before).
//!
//! The sends were copies out of the copies' CPU sides, which the card makes
//! when it comes to the submission. By then later submissions are prepared
//! (two frames of them with `VICTORY_RELAY`), and their refreshes have
//! written the same CPU sides: the earlier submission's shaders then read a
//! later one's bytes. For what the title's CPU writes that is as on the
//! console (it does not write what the card still reads). But the title's
//! own buffer copies are commands in its lists, and those are done by us
//! when a submission is prepared: "a value to a buffer, a draw that reads
//! it" in one submission and the same with another value in the next is
//! ordinary, and both draws read the second value.
//!
//! So each submission's bytes are taken out of the CPU sides into memory of
//! the submission's own when they are taken from the dirty lists, and the
//! card copies them from there. Runs of a few words, which a refresh that
//! sends only what changed makes many of, go as pairs of offset and value,
//! stored by one dispatch per copy; the others as a copy each.

use std::sync::atomic::AtomicU64;

use super::*;
use crate::shadow::Shadow;

pub(super) fn own() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_OWN").is_none_or(|v| v != "0"))
}

/// Runs up to this many bytes go as pairs.
const SHORT: usize = 256;

/// Whether a run of `len` bytes at offset `at` of a copy goes as pairs.
fn short(at: usize, len: usize) -> bool {
    len <= SHORT && at.is_multiple_of(4) && len.is_multiple_of(4)
}

/// Whether a run of `len` bytes at offset `at` of a copy in the card's memory
/// is no copy command of its own, but pairs of one dispatch.
pub(crate) fn goes_as_words(at: usize, len: usize) -> bool {
    own() && short(at, len)
}

/// Whether the title's bytes that go in under flights' writes
/// (`Shadow::merge_under_writes`) go in by whole words
/// (`VICTORY_UNDER_WORDS=0`: by the bytes that changed, as before).
///
/// By bytes nearly every run (a float's three low bytes) was a copy command
/// of its own, and a submission with more than 4,096 of them stood until the
/// flights had landed: 4 to 14 ms of a steady frame (session play-1125-0203:
/// "more changed runs than a submission sends up"), for some 20 KB. Whole
/// words are pairs of one dispatch, and are not counted.
///
/// A word is taken to be the title's or the shaders', not shared: where the
/// title changed a byte of a word of which a flight's shader writes another
/// byte, that byte is as it was before the flight. The landing rests on the
/// same ([`crate::shadow::exact_back`]).
pub(crate) fn words_under() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| own() && std::env::var_os("VICTORY_UNDER_WORDS").is_none_or(|v| v != "0"))
}

const SCATTER: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Part : register(b0) { uint at; uint count; };
ByteAddressBuffer pairs : register(t0);
RWByteAddressBuffer card : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    uint2 p = pairs.Load2(at + id.x * 8u);
    card.Store(p.x, p.y);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let code = compile(SCATTER, windows::core::s!("main"), windows::core::s!("cs_5_1")).ok()?;
        // SAFETY: the code lives through the calls; the root signature is
        // inside it.
        unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code).ok()?;
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            name(&pso, || "victory: changed words sent to the card".into());
            Some(Pass { root, pso })
        }
    })
    .as_ref()
}

/// Memory a submission's sends come from, mapped.
pub(super) struct Memory {
    buffer: ID3D12Resource,
    data: usize,
    size: u64,
    placement: Placement,
    #[cfg(feature = "diagnostics")]
    counted_pending: bool,
}

// SAFETY: a D3D12 object (free-threaded) and its mapping, with one owner.
unsafe impl Send for Memory {}

#[cfg(feature = "diagnostics")]
impl Memory {
    fn pending(&mut self) {
        if super::memory_checkpoint::enabled() {
            self.counted_pending = true;
            PENDING[self.placement as usize].fetch_add(self.size, Ordering::Relaxed);
        }
    }

    fn completed(&mut self) {
        if std::mem::take(&mut self.counted_pending) {
            PENDING[self.placement as usize].fetch_sub(self.size, Ordering::Relaxed);
        }
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Memory {
    fn drop(&mut self) {
        self.completed();
    }
}

const MIB: u64 = 1 << 20;
const MIN_SIZE: u64 = 8 * MIB;
const LARGE: u64 = 128 * MIB;
const SHARED_LIMIT: u64 = 768 * MIB;
const MAPPED_LIMIT: u64 = 256 * MIB;
const IDLE_MS: u64 = 15_000;

#[derive(Clone, Copy)]
enum Placement {
    Shared,
    MappedCard,
}

struct Idle<T> {
    memory: T,
    size: u64,
    entered: u64,
}

struct Spare<T> {
    idle: Vec<Idle<T>>,
    bytes: u64,
    limit: u64,
}

impl<T> Spare<T> {
    const fn new(limit: u64) -> Self {
        Self { idle: Vec::new(), bytes: 0, limit }
    }

    fn take(&mut self, index: usize) -> Idle<T> {
        let idle = self.idle.swap_remove(index);
        self.bytes -= idle.size;
        idle
    }

    fn give(&mut self, idle: Idle<T>, room: u64) -> Vec<Idle<T>> {
        let limit = self.limit.min(room);
        if idle.size > limit {
            return vec![idle];
        }
        self.bytes += idle.size;
        self.idle.push(idle);
        let mut released = Vec::new();
        self.shrink(limit, &mut released);
        released
    }

    fn trim(&mut self, now: u64, limit: u64, age: u64) -> Vec<Idle<T>> {
        self.limit = limit;
        let mut released = Vec::new();
        for i in (0..self.idle.len()).rev() {
            let idle = &self.idle[i];
            if idle.size >= LARGE && now.saturating_sub(idle.entered) >= age {
                released.push(self.take(i));
            }
        }
        self.shrink(limit, &mut released);
        released
    }

    fn shrink(&mut self, limit: u64, released: &mut Vec<Idle<T>>) {
        if self.bytes <= limit {
            return;
        }
        self.idle.sort_unstable_by_key(|idle| (idle.size, std::cmp::Reverse(idle.entered)));
        while self.bytes > limit {
            let idle = self.idle.pop().expect("counted idle upload bytes");
            self.bytes -= idle.size;
            released.push(idle);
        }
    }
}

/// Only allocations returned after their submission completed enter here.
static SPARE: Mutex<[Spare<Memory>; 2]> = Mutex::new([Spare::new(SHARED_LIMIT), Spare::new(MAPPED_LIMIT)]);
static RELEASED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
#[cfg(feature = "diagnostics")]
static PENDING: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Bytes retained from queue submission to completion handling, and bytes
/// reusable after completion. Skip the idle sample if the pool is busy.
#[cfg(feature = "diagnostics")]
pub(super) fn checkpoint_memory() -> ([u64; 2], Option<[u64; 2]>) {
    let idle = match SPARE.try_lock() {
        Ok(spare) => Some([spare[0].bytes, spare[1].bytes]),
        Err(std::sync::TryLockError::Poisoned(error)) => {
            let spare = error.into_inner();
            Some([spare[0].bytes, spare[1].bytes])
        }
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    (PENDING.each_ref().map(|bytes| bytes.load(Ordering::Relaxed)), idle)
}

fn checkout<T>(spares: &mut [Spare<T>; 2], size: u64) -> Option<T> {
    // Prefer the smallest eligible size class. Small requests leave a large
    // loading buffer idle so it can age out even while new flights complete.
    let ceiling = size.saturating_mul(2);
    let (kind, index, _) = spares.iter().enumerate()
        .flat_map(|(kind, spare)| spare.idle.iter().enumerate().map(move |(index, idle)| (kind, index, idle.size)))
        .filter(|&(_, _, capacity)| (size..=ceiling).contains(&capacity))
        .min_by_key(|&(_, _, capacity)| capacity)?;
    Some(spares[kind].take(index).memory)
}

fn shared_retention(limited_ram: bool, pressured: bool, critical: bool, pressure_trim: bool) -> (u64, u64) {
    if critical {
        (32 * MIB, 1_000)
    } else if pressure_trim && pressured {
        (128 * MIB, 5_000)
    } else if limited_ram {
        (256 * MIB, 10_000)
    } else {
        (SHARED_LIMIT, IDLE_MS)
    }
}

/// The diagnostic control keeps the critical limit and the ordinary pool
/// caps. It isolates the extra trim triggered by moderate pressure.
pub(super) fn pressure_trim() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_POOL_PRESSURE_TRIM").is_none_or(|v| v != "0"))
}

fn release_spares(placement: Placement, released: Vec<Idle<Memory>>) {
    let bytes = released.iter().map(|idle| idle.size).sum::<u64>();
    drop(released);
    if bytes > 0 {
        RELEASED[placement as usize].fetch_add(bytes, Ordering::Relaxed);
    }
}

pub(super) fn trim_idle() {
    let _stage = crate::timeline::span("cleanup: submission upload buffers");
    let (limit, age) = shared_retention(
        crate::residency::limited_host_ram(),
        crate::residency::pressured(),
        crate::residency::critical_commit(),
        pressure_trim(),
    );
    let now = coarse_ms();
    let (shared, mapped, shared_spare, mapped_spare) = {
        let mut spare = match SPARE.try_lock() {
            Ok(spare) => spare,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let [shared, mapped] = &mut *spare;
        let shared_released = shared.trim(now, limit, age);
        let mapped_released = mapped.trim(now, MAPPED_LIMIT, IDLE_MS);
        (shared_released, mapped_released, shared.bytes, mapped.bytes)
    };
    release_spares(Placement::Shared, shared);
    release_spares(Placement::MappedCard, mapped);
    let [shared_released, mapped_released] = RELEASED.each_ref().map(|bytes| bytes.swap(0, Ordering::Relaxed));
    if shared_released > 0 || mapped_released > 0 {
        tracing::info!(
            shared_spare_bytes = shared_spare,
            mapped_spare_bytes = mapped_spare,
            shared_released_bytes = shared_released,
            mapped_released_bytes = mapped_released,
            "released completed submission upload buffers"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(memory: u64, mib: u64, entered: u64) -> Idle<u64> {
        Idle { memory, size: mib * MIB, entered }
    }

    #[test]
    fn small_submissions_leave_the_large_loading_buffer_to_expire() {
        let mut pool = [Spare::new(SHARED_LIMIT), Spare::new(MAPPED_LIMIT)];
        assert!(pool[0].give(idle(1, 512, 0), SHARED_LIMIT).is_empty());
        assert!(checkout(&mut pool, 16 * MIB).is_none());
        assert!(pool[0].give(idle(2, 32, 0), SHARED_LIMIT).is_empty());
        assert!(pool[0].give(idle(3, 16, 0), SHARED_LIMIT).is_empty());
        for time in (1_000..IDLE_MS).step_by(1_000) {
            let ready = checkout(&mut pool, 16 * MIB).unwrap();
            assert_eq!(ready, 3);
            assert!(pool[0].give(idle(ready, 16, time), SHARED_LIMIT).is_empty());
        }
        assert!(pool[0].trim(IDLE_MS - 1, SHARED_LIMIT, IDLE_MS).is_empty());
        let released = pool[0].trim(IDLE_MS, SHARED_LIMIT, IDLE_MS);
        assert_eq!(released.iter().map(|one| one.memory).collect::<Vec<_>>(), [1]);
        assert_eq!(pool[0].bytes, 48 * MIB);
        assert_eq!(checkout(&mut pool, 16 * MIB), Some(3));
    }

    #[test]
    fn pressure_reduces_completed_shared_spares_and_preserves_mapped_and_checked_out_buffers() {
        let mut pool = [Spare::new(SHARED_LIMIT), Spare::new(MAPPED_LIMIT)];
        assert!(pool[0].give(idle(1, 512, 0), SHARED_LIMIT).is_empty());
        assert!(pool[0].give(idle(2, 64, 0), SHARED_LIMIT).is_empty());
        assert!(pool[0].give(idle(3, 32, 0), SHARED_LIMIT).is_empty());
        assert!(pool[1].give(idle(4, 128, 0), MAPPED_LIMIT).is_empty());
        let checked_out = checkout(&mut pool, 64 * MIB).unwrap();
        assert_eq!(checked_out, 2);

        let (limit, age) = shared_retention(true, true, false, true);
        let released = pool[0].trim(250, limit, age);
        assert_eq!(released.iter().map(|one| one.memory).collect::<Vec<_>>(), [1]);
        assert!(pool[0].give(idle(5, 64, 250), SHARED_LIMIT).is_empty());
        let (limit, age) = shared_retention(true, true, true, true);
        let released = pool[0].trim(2000, limit, age);
        assert_eq!(released.iter().map(|one| one.memory).collect::<Vec<_>>(), [5]);
        assert!(pool[1].trim(2000, MAPPED_LIMIT, IDLE_MS).is_empty());
        assert_eq!([pool[0].bytes, pool[1].bytes], [32 * MIB, 128 * MIB]);
        assert_eq!(pool[0].give(idle(checked_out, 64, 2000), SHARED_LIMIT)[0].memory, checked_out);

        let (limit, age) = shared_retention(true, false, false, true);
        assert!(pool[0].trim(3000, limit, age).is_empty());
        assert!(pool[0].give(idle(6, 64, 3000), SHARED_LIMIT).is_empty());
        assert_eq!(pool[0].bytes, 96 * MIB);
    }

    #[test]
    fn comparison_keeps_critical_and_normal_limits() {
        assert_eq!(shared_retention(false, true, false, false), (SHARED_LIMIT, IDLE_MS));
        assert_eq!(shared_retention(true, true, false, false), (256 * MIB, 10_000));
        assert_eq!(shared_retention(false, true, false, true), (128 * MIB, 5_000));
        assert_eq!(shared_retention(true, true, true, false), (32 * MIB, 1_000));
    }
}

/// Whether the memory lies in the card's memory, written by the CPU through
/// the bus (`VICTORY_SEND_BAR=1`): the copies on the card's drawing queue, which
/// nothing overlaps, then cross no bus. In a captured frame they took 5.4 ms of
/// the card's 30 (342 copies), and take 0.4 this way; but filling it takes the
/// submitting thread 8-9 ms a frame instead of 3 (73-93 MB, run card-3 against
/// card-1), so it is a loss while the card waits for that thread: off by
/// default.
fn on_card() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_BAR").is_some_and(|v| v == "1"))
}

fn memory(host: &Host, size: u64) -> Option<Memory> {
    // By doubles, so that the next of about this size finds it: what
    // submissions send differs from frame to frame.
    let size = size.max(MIN_SIZE).next_power_of_two();
    let reused = checkout(&mut SPARE.lock().unwrap_or_else(|e| e.into_inner()), size);
    if let Some(memory) = reused {
        return Some(memory);
    }
    let mapped = if on_card() { host.mapped_card_buffer(size, false) } else { None };
    let ((buffer, data), placement) = match mapped {
        Some(made) => (made, Placement::MappedCard),
        None => (host.upload_buffer(size)?, Placement::Shared),
    };
    name(&buffer, || "bytes a submission sends up".into());
    Some(Memory {
        buffer,
        data: data as usize,
        size,
        placement,
        #[cfg(feature = "diagnostics")]
        counted_pending: false,
    })
}

/// The submission has run.
pub(super) fn give_back(memory: Memory) {
    #[cfg(feature = "diagnostics")]
    let memory = {
        let mut memory = memory;
        memory.completed();
        memory
    };
    let placement = memory.placement;
    let idle = Idle { size: memory.size, entered: coarse_ms(), memory };
    let kept = if on_card() { MAPPED_LIMIT } else { SHARED_LIMIT };
    let released = {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        let kind = placement as usize;
        // Keep the original total ceiling when mapped requests sometimes
        // fall back to system memory. Pressure only changes the shared cap.
        let room = kept.saturating_sub(spare[1 - kind].bytes);
        spare[kind].give(idle, room)
    };
    release_spares(placement, released);
}

/// Since the last frame-rate line: bytes copied, runs copied, words stored,
/// microseconds of taking them out of the CPU sides.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// One copy's sends: ranges copied (offset in the copy, in the memory,
/// bytes), and its pairs (where in the memory, how many).
struct Copy {
    runs: Vec<(usize, u64, usize)>,
    pairs: (u64, u32),
}

/// Where a submission's bytes are taken to.
pub(super) struct Own {
    memory: Memory,
    copies: Vec<Copy>,
}

/// Runs whose pairs are one piece of work.
const RUNS_AT_A_TIME: usize = 4096;

/// Takes what `dirty` sends up out of the CPU sides.
pub(super) fn take(host: &Host, dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)]) -> Option<Own> {
    let began = std::time::Instant::now();
    pass(host)?;
    // Runs of whole words of the copy: only those are pairs. (A byte beside
    // them in a word may be the card's.)
    let short = |&(a, b): &(usize, usize)| short(a, b - a);
    let mut at = 0u64;
    let mut copies = Vec::with_capacity(dirty.len());
    for (_, ranges) in dirty {
        let mut runs = Vec::new();
        for &(a, b) in ranges.iter().filter(|r| !short(r)) {
            runs.push((a, at, b - a));
            at += ((b - a) as u64).next_multiple_of(16);
        }
        let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
        copies.push(Copy { runs, pairs: (at, words as u32) });
        at += (words as u64 * 8).next_multiple_of(16);
    }
    if at == 0 {
        return None;
    }
    let memory = memory(host, at)?;
    let mut moves: Vec<(usize, usize, usize)> = Vec::new();
    let mut work: Vec<(usize, &[(usize, usize)], usize)> = Vec::new();
    for ((shadow, ranges), copy) in dirty.iter().zip(&copies) {
        let from = shadow.card_data() as usize;
        moves.extend(copy.runs.iter().map(|&(a, to, n)| (from + a, memory.data + to as usize, n)));
        // (80,000 runs of some words a frame: in pieces of work.)
        let mut to = memory.data + copy.pairs.0 as usize;
        for ranges in ranges.chunks(RUNS_AT_A_TIME) {
            let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
            if words > 0 {
                work.push((from, ranges, to));
                to += words * 8;
            }
        }
    }
    let one = |i: usize| {
        let (from, ranges, to) = work[i];
        let mut to = to as *mut [u32; 2];
        for &(a, b) in ranges.iter().filter(|r| short(r)) {
            for offset in (a..b).step_by(4) {
                // SAFETY: inside the copy's mapping (its CPU side, which
                // the thread that asked, and waits, alone writes in these
                // ranges) and inside the memory, which has room for every
                // pair, a piece of work's behind the last one's.
                unsafe {
                    let word = ((from + offset) as *const u32).read_unaligned();
                    to.write([offset as u32, word]);
                    to = to.add(1);
                }
            }
        }
    };
    crate::land::each_under(work.len(), &one);
    STATS[0].fetch_add(moves.iter().map(|m| m.2 as u64).sum(), Ordering::Relaxed);
    STATS[1].fetch_add(moves.len() as u64, Ordering::Relaxed);
    STATS[2].fetch_add(copies.iter().map(|c| u64::from(c.pairs.1)).sum(), Ordering::Relaxed);
    crate::shadow::copy_all(moves);
    STATS[3].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    Some(Own { memory, copies })
}

impl Own {
    /// Records the sends into `list`; the copies that `looked` says are in
    /// `COPY_DEST`, the others in the common state. Those with a "before" are
    /// left readable by compute shaders.
    ///
    /// # Safety
    /// An open list of ours, whose compute state is set anew behind this.
    pub(super) unsafe fn record(
        &self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)],
        looked: impl Fn(&Shadow) -> bool,
    ) {
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dest = D3D12_RESOURCE_STATE_COPY_DEST;
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for ((shadow, _), copy) in dirty.iter().zip(&self.copies) {
            for &(a, from, n) in &copy.runs {
                // SAFETY: the caller's; live buffers, ranges inside them.
                unsafe { list.CopyBufferRegion(&shadow.buffer, a as u64, &self.memory.buffer, from, n as u64) };
            }
            let mut state = (looked(shadow) || !copy.runs.is_empty()).then_some(dest);
            if copy.pairs.1 > 0 {
                if let Some(was) = state {
                    first.push(transition(&shadow.buffer, was, write));
                }
                state = Some(write);
            }
            let hashed = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            if let Some(was) = state
                && hashed
                && (!copy.runs.is_empty() || copy.pairs.1 > 0)
            {
                last.push(transition(&shadow.buffer, was, read));
            }
        }
        // SAFETY: the caller's; live objects.
        unsafe {
            if !first.is_empty() {
                list.ResourceBarrier(&first);
            }
            if let Some(pass) = pass(host)
                && self.copies.iter().any(|c| c.pairs.1 > 0)
            {
                list.SetComputeRootSignature(&pass.root);
                list.SetPipelineState(&pass.pso);
                list.SetComputeRootShaderResourceView(1, self.memory.buffer.GetGPUVirtualAddress());
                for ((shadow, _), copy) in dirty.iter().zip(&self.copies).filter(|(_, c)| c.pairs.1 > 0) {
                    list.SetComputeRootUnorderedAccessView(2, shadow.buffer.GetGPUVirtualAddress());
                    const MOST: u32 = 64 * D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
                    let (at, words) = copy.pairs;
                    let mut done = 0;
                    while done < words {
                        let n = (words - done).min(MOST);
                        let constants = [at as u32 + done * 8, n];
                        list.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
                        list.Dispatch(n.div_ceil(64), 1, 1);
                        done += n;
                    }
                }
            }
            if !last.is_empty() {
                list.ResourceBarrier(&last);
            }
        }
    }

    /// The memory, to be kept until the submission has run.
    pub(super) fn memory(self) -> Memory {
        #[cfg(feature = "diagnostics")]
        {
            let mut memory = self.memory;
            memory.pending();
            memory
        }
        #[cfg(not(feature = "diagnostics"))]
        self.memory
    }
}

//! Every pipeline the title has ever created, kept on disk
//! (`VICTORY_PIPELINE_BOOK=1`), and their host pipelines made ahead of a run
//! (`victory warm`), so that the driver's own cache on disk has them before
//! a draw asks for one.
//!
//! The title creates 84,000 pipelines while it loads and draws with some
//! 2,000 of them; which ones is known from earlier runs (`library`), and
//! those are made during loading. One met for the first time (a place never
//! seen, or everything after a change of the translator or of the driver) is
//! compiled when a draw wants it. Making all of them in the running title
//! (`VICTORY_EARLY_ALL=1`) ended it inside the driver's compiler; made here,
//! a compiler that crashes or hangs ends a child process, costs that pipeline
//! alone and is named in `warm-bad.txt`.
//!
//! Two files beside the library, both only ever added to (a torn end is cut
//! off): `known-shaders.bin` (stage, hash, length, container) and
//! `known-pipelines.bin` (length, then the key, the shaders' stages and
//! hashes, and the graphics state). They hold the title's own code: they stay
//! in the cache folder.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

mod index;
pub use index::{PreparationCatalogue, WorkerCatalogue, make_indexed};
pub use super::library::LibraryPreparation;

const SHADERS: &str = "known-shaders.bin";
const PIPELINES: &str = "known-pipelines.bin";
/// Stages by their number in the files.
const STAGES: [&str; 8] =
    ["vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh"];

/// `VICTORY_PIPELINE_BOOK=1`: the pipelines the title creates are kept.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_BOOK").is_some_and(|v| v == "1"))
}

/// Bytes still owed for one pipeline. Shader records always precede the
/// pipeline which references them, including when a failed write is retried.
#[derive(Default)]
struct Pending {
    shaders: Vec<u8>,
    pipeline: Vec<u8>,
}

struct Book {
    dir: PathBuf,
    keys: HashSet<[u8; 16]>,
    shaders: HashSet<[u8; 32]>,
    pending: VecDeque<Pending>,
    pending_bytes: usize,
    /// A partial append could not be rolled back. Do not append beyond its
    /// torn tail; the next startup will try to truncate the file again.
    jammed: [bool; 2],
}

/// Bound retained data when the cache is unwritable. Rejected entries are
/// not marked seen, so another occurrence can be recorded after recovery.
const MAX_PENDING_BYTES: usize = 64 << 20;

impl Book {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            keys: HashSet::new(),
            shaders: HashSet::new(),
            pending: VecDeque::new(),
            pending_bytes: 0,
            jammed: [false; 2],
        }
    }

    fn note(&mut self, id: [u8; 16], shaders: &[Arc<Shader>], state: Option<&[u8]>) {
        if shaders.is_empty() || shaders.len() > u8::MAX as usize || self.keys.contains(&id) {
            return;
        }
        let mut new_hashes = HashSet::new();
        let mut records = Vec::with_capacity(shaders.len());
        let mut bytes = 4 + 16 + 1 + shaders.len() * 33 + 1;
        let Some(with_state) = bytes.checked_add(state.map_or(0, <[u8]>::len)) else { return };
        bytes = with_state;
        for shader in shaders {
            let hash = *blake3::hash(&shader.container).as_bytes();
            let stage = STAGES.iter().position(|&x| x == shader.stage).unwrap_or(0) as u8;
            let new = !self.shaders.contains(&hash) && new_hashes.insert(hash);
            if new {
                if shader.container.len() > u32::MAX as usize {
                    return;
                }
                let Some(total) = bytes.checked_add(37).and_then(|n| n.checked_add(shader.container.len())) else {
                    return;
                };
                bytes = total;
            }
            records.push((shader, hash, stage, new));
        }
        if self.pending_bytes.checked_add(bytes).is_none_or(|n| n > MAX_PENDING_BYTES) {
            return;
        }

        let mut pending = Pending::default();
        let mut entry = id.to_vec();
        entry.push(shaders.len() as u8);
        for (shader, hash, stage, new) in records {
            entry.push(stage);
            entry.extend(hash);
            if new {
                pending.shaders.push(stage);
                pending.shaders.extend(hash);
                pending.shaders.extend((shader.container.len() as u32).to_le_bytes());
                pending.shaders.extend(&shader.container);
            }
        }
        entry.push(u8::from(state.is_some()));
        entry.extend(state.unwrap_or_default());
        pending.pipeline.extend((entry.len() as u32).to_le_bytes());
        pending.pipeline.extend(entry);
        self.keys.insert(id);
        self.shaders.extend(new_hashes);
        self.pending_bytes += bytes;
        self.pending.push_back(pending);
    }
}

static BOOK: OnceLock<Option<Mutex<Book>>> = OnceLock::new();

fn book() -> Option<&'static Mutex<Book>> {
    BOOK.get_or_init(|| {
        let dir = super::library::folder().filter(|_| on())?;
        std::fs::create_dir_all(&dir).ok()?;
        let mut keys = HashSet::new();
        let mut shaders = HashSet::new();
        let ends = [
            walk_shaders(&dir, |_, hash, _, _| {
                shaders.insert(hash);
            }),
            walk_pipelines(&dir, |_, bytes| {
                keys.extend(bytes.first_chunk::<16>().copied());
            }),
        ];
        let mut jammed = [false; 2];
        for (which, (file, end)) in [SHADERS, PIPELINES].iter().zip(ends).enumerate() {
            let path = dir.join(file);
            if std::fs::metadata(&path).is_ok_and(|m| m.len() > end)
            {
                if let Err(error) = std::fs::OpenOptions::new().write(true).open(&path).and_then(|f| f.set_len(end)) {
                    jammed[which] = true;
                    tracing::warn!(%error, file, "could not truncate a torn title pipeline cache; appends paused");
                }
            }
        }
        tracing::info!(pipelines = keys.len(), shaders = shaders.len(), "title pipelines known from earlier runs");
        let spawned = std::thread::Builder::new().name("victory-known".into()).spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                flush();
            }
        });
        spawned.ok()?;
        Some(Mutex::new(Book { keys, shaders, jammed, ..Book::new(dir) }))
    })
    .as_ref()
}

/// The title created a pipeline.
pub(super) fn note(key: &str, shaders: &[Arc<Shader>], graphics: Option<&GraphicsState>) {
    let Some(book) = book() else { return };
    let mut id = [0u8; 16];
    for (at, b) in id.iter_mut().enumerate() {
        *b = key.get(2 * at..2 * at + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(0);
    }
    let mut state = graphics.map(|_| Vec::new());
    if let (Some(graphics), Some(bytes)) = (graphics, state.as_mut()) {
        graphics.put(bytes);
    }
    book.lock().unwrap_or_else(|e| e.into_inner()).note(id, shaders, state.as_deref());
}

/// What `flush_one` needs from an append-only destination: its current
/// length, one attempt to append more bytes, and a way to roll it back to a
/// length. A trait so tests can inject the "a write fails after some bytes
/// already landed" case that an ordinary file cannot be made to do on
/// demand; `std::fs::File` (below) is the only production implementation,
/// so this changes nothing about how the files are opened or written in the
/// running game.
trait Append {
    fn len(&mut self) -> std::io::Result<u64>;
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    fn set_len(&mut self, len: u64) -> std::io::Result<()>;
}

impl Append for std::fs::File {
    fn len(&mut self) -> std::io::Result<u64> {
        Ok(self.metadata()?.len())
    }
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        std::io::Write::write_all(self, bytes)
    }
    fn set_len(&mut self, len: u64) -> std::io::Result<()> {
        std::fs::File::set_len(self, len)
    }
}

/// A write that did not reach disk. `rollback_error` is `Some` only when the
/// file could not be restored to the length it had before the attempt — the
/// one case that leaves a torn tail this process cannot clean up itself.
struct AppendFailure {
    write_error: std::io::Error,
    rollback_error: Option<std::io::Error>,
}

/// Appends `bytes` to `target`, rolling it back to its length from before
/// this call if the write fails partway, so a retry with the same `bytes`
/// never duplicates what already landed.
fn append_with_rollback(target: &mut impl Append, bytes: &[u8]) -> Result<(), AppendFailure> {
    let pre_len = target.len().map_err(|e| AppendFailure { write_error: e, rollback_error: None })?;
    if let Err(write_error) = target.write_all(bytes) {
        let rollback_error = target.set_len(pre_len).err();
        return Err(AppendFailure { write_error, rollback_error });
    }
    Ok(())
}

fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).append(true).open(path)
}

/// Successfully appends `bytes` to `dir.join(file)` (a no-op if `bytes` is empty:
/// nothing was owed). `true` on success. On failure, logs and, if even the
/// rollback failed, marks `which` (0 = shaders, 1 = pipelines) jammed for
/// the rest of this process.
fn commit(book: &Mutex<Book>, dir: &Path, file: &str, which: usize, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let outcome = open_append(&dir.join(file))
        .map_err(|e| AppendFailure { write_error: e, rollback_error: None })
        .and_then(|mut f| append_with_rollback(&mut f, bytes));
    match outcome {
        Ok(()) => true,
        Err(failure) => {
            tracing::warn!(error = %failure.write_error, file, "title pipelines not written down, will retry");
            if let Some(rollback_error) = failure.rollback_error {
                tracing::error!(
                    error = %rollback_error,
                    file,
                    "could not undo a partial write to a title pipeline cache file; pausing it until the next run"
                );
                book.lock().unwrap_or_else(|e| e.into_inner()).jammed[which] = true;
            }
            false
        }
    }
}

/// `Progress`: the oldest pending entry is now fully written, there may be
/// more. `Stop`: nothing more to do right now (the queue is empty, or a file
/// is jammed) — `flush` should not call this again this round.
enum FlushStep {
    Progress,
    Stop,
}

fn flush_one(book: &Mutex<Book>) -> FlushStep {
    let (dir, shaders, pipeline, skip) = {
        let locked = book.lock().unwrap_or_else(|e| e.into_inner());
        let Some(front) = locked.pending.front() else { return FlushStep::Stop };
        let needs_shaders = !front.shaders.is_empty();
        let skip = (needs_shaders && locked.jammed[0]) || locked.jammed[1];
        (locked.dir.clone(), front.shaders.clone(), front.pipeline.clone(), skip)
    };
    if skip {
        return FlushStep::Stop;
    }
    if !shaders.is_empty() {
        if !commit(book, &dir, SHADERS, 0, &shaders) {
            return FlushStep::Stop;
        }
        // Written: clear just this entry's shader debt, never touching
        // anything `note` may have pushed to the back meanwhile.
        let mut locked = book.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(front) = locked.pending.front_mut() {
            front.shaders.clear();
            locked.pending_bytes -= shaders.len();
        }
    }
    if !commit(book, &dir, PIPELINES, 1, &pipeline) {
        return FlushStep::Stop;
    }
    {
        let mut locked = book.lock().unwrap_or_else(|e| e.into_inner());
        locked.pending.pop_front();
        locked.pending_bytes -= pipeline.len();
    }
    FlushStep::Progress
}

/// Writes down as much of what was noted as it can, oldest first, stopping
/// at the first entry it cannot finish (so later entries never jump ahead of
/// one still owed, keeping the two files consistent). Safe to call again
/// later: an entry only leaves the queue once both its files are written, so
/// a later call resumes exactly where this one stopped.
fn flush_book(book: &Mutex<Book>) {
    let mut done = 0usize;
    while let FlushStep::Progress = flush_one(book) {
        done += 1;
    }
    if done > 0 {
        tracing::info!(pipelines = done, "title pipelines written down");
    }
}

/// Only the book's background thread drains this queue. Producers append
/// under its mutex, while filesystem I/O runs without holding that mutex.
fn flush() {
    let Some(Some(book)) = BOOK.get() else { return };
    flush_book(book);
}

/// Calls `f` with each container's stage, hash, place and length; where the
/// last whole one ends.
fn walk_shaders(dir: &Path, mut f: impl FnMut(u8, [u8; 32], u64, u32)) -> u64 {
    let Ok(file) = std::fs::File::open(dir.join(SHADERS)) else { return 0 };
    let len = file.metadata().map_or(0, |m| m.len());
    let mut file = std::io::BufReader::new(file);
    let mut at = 0;
    let mut head = [0u8; 37];
    while file.read_exact(&mut head).is_ok() {
        let size = u32::from_le_bytes([head[33], head[34], head[35], head[36]]);
        if at + 37 + u64::from(size) > len || file.seek_relative(i64::from(size)).is_err() {
            break;
        }
        let mut hash = [0; 32];
        hash.copy_from_slice(&head[1..33]);
        f(head[0], hash, at + 37, size);
        at += 37 + u64::from(size);
    }
    at
}

/// Calls `f` with each pipeline's number and entry; where the last whole one
/// ends.
fn walk_pipelines(dir: &Path, mut f: impl FnMut(usize, &[u8])) -> u64 {
    let bytes = std::fs::read(dir.join(PIPELINES)).unwrap_or_default();
    let (mut at, mut n) = (0, 0);
    while let Some(head) = bytes.get(at..at + 4) {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(entry) = bytes.get(at + 4..at + 4 + size) else { break };
        f(n, entry);
        (at, n) = (at + 4 + size, n + 1);
    }
    at as u64
}

/// How many pipelines are known in `dir`.
pub fn count(dir: &Path) -> usize {
    let mut n = 0;
    walk_pipelines(dir, |_, _| n += 1);
    n
}

/// The key of each pipeline known in `dir`, as the early list has it.
pub fn keys(dir: &Path) -> Vec<String> {
    let mut all = Vec::new();
    walk_pipelines(dir, |_, e| {
        all.push(e.get(..16).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect());
    });
    all
}

/// What a driver's cached pipelines depend on besides the title's: the
/// translator with its settings, and the driver.
pub fn fingerprint() -> String {
    // Device creation publishes the wave and other host facts that shader
    // translation keys use. Sample the same facts as the compiler workers.
    let driver = crate::host::host().map(|host| host.driver());
    let mut h = blake3::Hasher::new();
    h.update(&crate::shader_cache::translation());
    if let Some(driver) = driver {
        h.update(&driver.to_le_bytes());
    }
    h.update(&super::samplers::order());
    h.finalize().to_hex()[..16].to_owned()
}

pub const STALL_HINT_FILE: &str = "early-pipeline-stalls.txt";
pub const STALL_HINT_LEGACY_FORMAT: &str = "COASTLINE_PIPELINE_STALLS_V1";
pub const STALL_HINT_FORMAT: &str = "COASTLINE_PIPELINE_STALLS_V2";
pub const STALL_HINT_MAX: usize = 256;
pub const STALL_HINT_MIN_MS: u32 = 50;
pub const STALL_HINT_MAX_MS: u32 = 60_000;
pub const STALL_COST_FILE: &str = "early-pipeline-costs.txt";
pub const STALL_COST_FORMAT: &str = "COASTLINE_PIPELINE_COSTS_V1";
pub const STALL_COST_MAX_MS: u32 = 180_000;

/// Collect actual draw/dispatch waits and let compatible warm-up runs use
/// them to reorder work that the ordinary catalogue rules already selected.
pub fn stall_priority_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WARM_STALL_PRIORITY").is_some_and(|v| v == "1"))
}

/// Learn and use the cost of pipelines that blocked drawing during startup.
pub fn stall_cost_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| stall_priority_enabled()
        && std::env::var_os("VICTORY_WARM_STALL_COST").is_some_and(|v| v == "1"))
}

/// Exact runtime inputs required before a worker can report a reusable
/// translator refusal. Failure to probe the device or sampler book is a miss.
pub fn refusal_context() -> Option<String> {
    let host = crate::host::host()?;
    let driver = host.driver();
    if driver == 0 {
        return None;
    }
    let sampler_order = super::samplers::refusal_order()?;
    // SAFETY: querying a live device's adapter identity does not mutate it.
    let adapter = unsafe { host.device.GetAdapterLuid() };
    let mut h = blake3::Hasher::new();
    h.update(b"Coastline translator refusal context v1\0");
    h.update(&crate::shader_cache::translation());
    h.update(&adapter.LowPart.to_le_bytes());
    h.update(&adapter.HighPart.to_le_bytes());
    h.update(&driver.to_le_bytes());
    h.update(&sampler_order);
    Some(h.finalize().to_hex().to_string())
}

/// The translations of earlier runs are in `dir` (the pipeline library is
/// not used: what is made here is the driver's to keep).
pub fn use_translations(dir: PathBuf) {
    crate::shader_cache::use_shader_cache(dir);
}

/// Hold one of this preparation's offline compiler permits while a child
/// owns a device and its translated shaders. Admission shares the existing
/// commit thresholds and lets one worker progress even under pressure.
pub fn with_warm_worker<T>(work: impl FnOnce() -> T) -> T {
    super::make::with_warm_worker(work)
}

/// At a complete batch boundary, retire a child whose private commitment is
/// large or whose host no longer has headroom for retained compiler state.
pub fn keep_warm_worker() -> bool {
    super::make::keep_warm_worker()
}

/// The translations and the host pipeline library of a run are in the cache
/// folder `shaders`'s neighbours: what [`make`] makes from now on is stored in
/// that library (`victory preload`), which the runs load at their start.
pub fn use_library(shaders: PathBuf) {
    super::library::use_pipeline_cache(shaders.with_file_name("pipelines"));
    crate::shader_cache::use_shader_cache(shaders);
}

/// Writes the library [`use_library`] filled.
pub fn keep_library() {
    super::library::save(true);
}

/// Publish an offline preparation batch without writing gameplay hints.
/// Returns the bytes written and the pipelines stored and loaded by this process.
pub fn keep_prepared_library() -> std::io::Result<(u64, u64, u64)> {
    super::library::save_prepared()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preparation {
    Prepared,
    UnsupportedShader,
    Retry,
}

/// Makes the host pipelines of those of `which` (numbers in the file) and
/// lets each go again: the driver's cache on disk keeps them. `each` is told
/// the number before, and what came of it after: milliseconds and result.
pub fn make(dir: &Path, which: &[usize], mut each: impl FnMut(usize, Option<(f64, Preparation)>)) {
    make_with_library_status(dir, which, |index, result| {
        each(index, result.map(|(ms, preparation, _)| (ms, preparation)));
    });
}

/// Report both driver preparation and independently confirmed library residency.
pub fn make_with_library_status(
    dir: &Path, which: &[usize], mut each: impl FnMut(usize, Option<(f64, Preparation, LibraryPreparation)>),
) {
    let mut places = HashMap::new();
    walk_shaders(dir, |stage, hash, at, len| {
        places.insert(hash, (stage, at, len));
    });
    let Ok(mut file) = std::fs::File::open(dir.join(SHADERS)) else { return };
    let wanted: HashSet<usize> = which.iter().copied().collect();
    let mut entries = HashMap::new();
    walk_pipelines(dir, |n, bytes| {
        if wanted.contains(&n) {
            entries.insert(n, bytes.to_vec());
        }
    });
    let mut read = |hash: &[u8; 32]| {
        let &(_, at, len) = places.get(hash)?;
        let mut bytes = vec![0; len as usize];
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    for n in which {
        let Some(entry) = entries.get(n) else { continue };
        each(*n, None);
        let began = std::time::Instant::now();
        let (made, library) = if let Some(key) = entry.first_chunk::<16>() {
            super::library::record_prepared(key, || prepare(parse(entry, &mut read)))
        } else {
            (Preparation::Retry, LibraryPreparation::Unconfirmed)
        };
        each(*n, Some((began.elapsed().as_secs_f64() * 1e3, made, library)));
    }
}

type PipelineEntry = (Vec<Arc<Shader>>, Option<Box<GraphicsState>>);

fn prepare(entry: Option<PipelineEntry>) -> Preparation {
    let Some((shaders, graphics)) = entry else { return Preparation::Retry };
    let mut unsupported = None;
    if HostPipeline::new_with_unsupported(&shaders, graphics.as_deref(), &mut unsupported).is_some() {
        Preparation::Prepared
    } else if unsupported.is_some() {
        Preparation::UnsupportedShader
    } else {
        Preparation::Retry
    }
}

fn parse(
    entry: &[u8],
    read: &mut impl FnMut(&[u8; 32]) -> Option<Vec<u8>>,
) -> Option<PipelineEntry> {
    let mut rest = entry.get(16..)?;
    let (&count, after) = rest.split_first()?;
    rest = after;
    let mut shaders = Vec::new();
    for _ in 0..count {
        let (head, after) = rest.split_first_chunk::<33>()?;
        rest = after;
        let mut hash = [0; 32];
        hash.copy_from_slice(&head[1..]);
        let stage = STAGES.get(usize::from(head[0]))?;
        let bytes = read(&hash)?;
        let digest = blake3::hash(&bytes);
        if digest.as_bytes() != &hash {
            return None;
        }
        shaders.push(super::shader_hashed(stage, &bytes, digest));
    }
    let (&graphics, rest) = rest.split_first()?;
    let g = match graphics {
        0 => None,
        _ => Some(Box::new(GraphicsState::get(rest)?)),
    };
    Some((shaders, g))
}

/// Calls `$f` with each number of a graphics state but its input elements',
/// as a place of 32 bits, in one order.
macro_rules! numbers {
    ($g:expr, $f:ident) => {{
        $f!($g.blend.AlphaToCoverageEnable.0);
        $f!($g.blend.IndependentBlendEnable.0);
        for t in &mut $g.blend.RenderTarget {
            $f!(t.BlendEnable.0);
            $f!(t.LogicOpEnable.0);
            $f!(t.SrcBlend.0);
            $f!(t.DestBlend.0);
            $f!(t.BlendOp.0);
            $f!(t.SrcBlendAlpha.0);
            $f!(t.DestBlendAlpha.0);
            $f!(t.BlendOpAlpha.0);
            $f!(t.LogicOp.0);
            $f!(t.RenderTargetWriteMask);
        }
        $f!($g.sample_mask);
        $f!($g.rasterizer.FillMode.0);
        $f!($g.rasterizer.CullMode.0);
        $f!($g.rasterizer.FrontCounterClockwise.0);
        $f!($g.rasterizer.DepthBias);
        $f!($g.rasterizer.DepthClipEnable.0);
        $f!($g.rasterizer.MultisampleEnable.0);
        $f!($g.rasterizer.AntialiasedLineEnable.0);
        $f!($g.rasterizer.ForcedSampleCount);
        $f!($g.rasterizer.ConservativeRaster.0);
        $f!($g.depth.DepthEnable.0);
        $f!($g.depth.DepthWriteMask.0);
        $f!($g.depth.DepthFunc.0);
        $f!($g.depth.StencilEnable.0);
        $f!($g.depth.StencilReadMask);
        $f!($g.depth.StencilWriteMask);
        for face in [&mut $g.depth.FrontFace, &mut $g.depth.BackFace] {
            $f!(face.StencilFailOp.0);
            $f!(face.StencilDepthFailOp.0);
            $f!(face.StencilPassOp.0);
            $f!(face.StencilFunc.0);
        }
        $f!($g.strip_cut.0);
        $f!($g.topology.0);
        $f!($g.targets.NumRenderTargets);
        for format in &mut $g.targets.RTFormats {
            $f!(format.0);
        }
        $f!($g.depth_format.0);
        $f!($g.samples.Count);
        $f!($g.samples.Quality);
    }};
}

impl GraphicsState {
    /// The state as bytes.
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.depth_bounds));
        for f in [self.rasterizer.DepthBiasClamp, self.rasterizer.SlopeScaledDepthBias] {
            out.extend(f.to_le_bytes());
        }
        let mut plain = GraphicsState {
            blend: self.blend,
            sample_mask: self.sample_mask,
            rasterizer: self.rasterizer,
            depth: self.depth,
            strip_cut: self.strip_cut,
            topology: self.topology,
            targets: self.targets,
            depth_format: self.depth_format,
            samples: self.samples,
            ..Default::default()
        };
        macro_rules! write {
            ($x:expr) => {
                out.extend(($x as u32).to_le_bytes())
            };
        }
        numbers!(plain, write);
        out.push(self.inputs.len() as u8);
        for (e, name) in self.inputs.iter().zip(&self.names) {
            let name = name.as_bytes();
            out.push(name.len() as u8);
            out.extend(name);
            for v in [
                e.SemanticIndex,
                e.Format.0 as u32,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0 as u32,
                e.InstanceDataStepRate,
            ] {
                out.extend(v.to_le_bytes());
            }
        }
    }

    fn get(bytes: &[u8]) -> Option<GraphicsState> {
        let mut g = GraphicsState::default();
        let (&bounds, mut rest) = bytes.split_first()?;
        g.depth_bounds = bounds != 0;
        let mut next = || {
            let (head, after) = rest.split_first_chunk::<4>()?;
            rest = after;
            Some(u32::from_le_bytes(*head))
        };
        g.rasterizer.DepthBiasClamp = f32::from_bits(next()?);
        g.rasterizer.SlopeScaledDepthBias = f32::from_bits(next()?);
        macro_rules! read {
            ($x:expr) => {
                $x = next()? as _
            };
        }
        numbers!(g, read);
        let (&count, mut rest) = rest.split_first()?;
        let mut elements = Vec::new();
        for _ in 0..count {
            let (&len, after) = rest.split_first()?;
            let (name, after) = after.split_at_checked(usize::from(len))?;
            let (numbers, after) = after.split_first_chunk::<24>()?;
            rest = after;
            let mut v = [0u32; 6];
            for (v, b) in v.iter_mut().zip(numbers.chunks_exact(4)) {
                *v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            elements.push((CString::new(name).ok()?, v));
        }
        g.names = elements.iter().map(|e| e.0.clone()).collect();
        g.inputs = g
            .names
            .iter()
            .zip(&elements)
            .map(|(name, (_, v))| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: v[0],
                Format: DXGI_FORMAT(v[1] as i32),
                InputSlot: v[2],
                AlignedByteOffset: v[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(v[4] as i32),
                InstanceDataStepRate: v[5],
            })
            .collect();
        Some(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_distinguishes_typed_unsupported_from_other_failures() {
        use crate::shader_cache::LoadError;
        use victory_shader::ShaderError;

        let fixtures = [
            (LoadError::Translation(ShaderError::Unsupported { offset: 0, what: "fixture opcode" }), Preparation::UnsupportedShader),
            (LoadError::Translation(ShaderError::Malformed("fixture")), Preparation::Retry),
            (LoadError::Cache("fixture unsupported cache lock".to_owned()), Preparation::Retry),
        ];
        for (index, (failure, expected)) in fixtures.into_iter().enumerate() {
            let shader = super::super::shader("compute", format!("typed preparation refusal {index}").as_bytes());
            assert!(shader.translated.set(Err(failure)).is_ok());
            assert_eq!(prepare(Some((vec![shader], None))), expected);
        }
        assert_eq!(prepare(None), Preparation::Retry);
    }

    #[test]
    fn preparation_rejects_mismatching_catalogue_shader_bytes() {
        let bytes = b"shader bytes in preparation catalogue";
        let mut entry = vec![0; 16];
        entry.extend([1, 5]); // One compute shader.
        entry.extend(blake3::hash(bytes).as_bytes());
        entry.push(0); // No graphics state.
        assert!(parse(&entry, &mut |_| Some(bytes.to_vec())).is_some());
        assert!(parse(&entry, &mut |_| Some(b"stale fixture shader".to_vec())).is_none());
    }

    #[test]
    fn a_state_comes_back_as_it_was() {
        let mut g = GraphicsState { sample_mask: 7, depth_bounds: true, ..Default::default() };
        g.rasterizer.DepthBias = -3;
        g.rasterizer.SlopeScaledDepthBias = 1.25;
        g.blend.RenderTarget[3].RenderTargetWriteMask = 5;
        g.depth.StencilReadMask = 9;
        g.targets.NumRenderTargets = 2;
        g.targets.RTFormats[1] = DXGI_FORMAT_R8_UNORM;
        g.depth_format = DXGI_FORMAT_D32_FLOAT;
        g.names = vec![CString::new("POSITION").unwrap(), CString::new("T").unwrap()];
        g.inputs = g
            .names
            .iter()
            .enumerate()
            .map(|(n, name)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: n as u32,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 2,
                AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                InstanceDataStepRate: 4,
            })
            .collect();
        let mut bytes = Vec::new();
        g.put(&mut bytes);
        let back = GraphicsState::get(&bytes).expect("whole");
        assert_eq!(back.describe(), g.describe());
        assert!(GraphicsState::get(&bytes[..bytes.len() - 1]).is_none());
        assert!(GraphicsState::get(&bytes[..9]).is_none());
    }

    #[test]
    fn a_torn_end_is_not_read() {
        let dir = std::env::temp_dir().join(format!("victory-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = Vec::new();
        for n in 0..3u8 {
            bytes.extend(20u32.to_le_bytes());
            bytes.extend([n; 20]);
        }
        std::fs::write(dir.join(PIPELINES), &bytes[..bytes.len() - 5]).unwrap();
        assert_eq!(count(&dir), 2);
        assert_eq!(keys(&dir)[1], "01".repeat(16));
        assert_eq!(walk_pipelines(&dir, |_, _| ()), 48);
        let mut shader = vec![5u8];
        shader.extend([9; 32]);
        shader.extend(4u32.to_le_bytes());
        shader.extend([1, 2, 3, 4]);
        let one = shader.len() as u64;
        shader.extend_from_slice(&shader.clone()[..20]);
        std::fs::write(dir.join(SHADERS), &shader).unwrap();
        let mut seen = Vec::new();
        assert_eq!(walk_shaders(&dir, |stage, hash, at, len| seen.push((stage, hash[0], at, len))), one);
        assert_eq!(seen, [(5, 9, 37, 4)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn flush_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-known-flush-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pending_entry(shader_tag: u8, pipeline_tag: u8) -> Pending {
        Pending { shaders: vec![shader_tag; 20], pipeline: vec![pipeline_tag; 24] }
    }

    fn book_with(dir: PathBuf, entries: impl IntoIterator<Item = Pending>) -> Arc<Mutex<Book>> {
        let pending: VecDeque<Pending> = entries.into_iter().collect();
        let pending_bytes = pending.iter().map(|p| p.shaders.len() + p.pipeline.len()).sum();
        Arc::new(Mutex::new(Book {
            dir,
            keys: HashSet::new(),
            shaders: HashSet::new(),
            pending,
            pending_bytes,
            jammed: [false; 2],
        }))
    }

    /// Replaces the file at `path` with a directory, so `OpenOptions::open`
    /// fails for it deterministically and portably — no quota or
    /// permissions juggling needed to reproduce "the file could not be
    /// opened".
    fn block_with_directory(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
    }

    #[test]
    fn a_record_rejected_for_being_over_the_pending_budget_is_not_marked_seen() {
        let dir = flush_test_dir("over-budget");
        let shader = super::super::shader("pixel", b"known test over budget");
        let mut book = Book::new(dir.clone());
        book.pending_bytes = MAX_PENDING_BYTES - 1; // too little room for this complete entry

        book.note([1; 16], std::slice::from_ref(&shader), None);
        assert!(book.pending.is_empty(), "no room in the budget, so nothing is queued");
        assert!(!book.keys.contains(&[1; 16]), "a rejected record must not be marked as already seen");
        assert!(book.shaders.is_empty(), "rejection must not consume its shader records either");

        book.pending_bytes = 0; // room again
        book.note([1; 16], std::slice::from_ref(&shader), None);
        assert_eq!(book.pending.len(), 1, "retried once there was room, because it was never marked seen");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_opening_the_first_file_leaves_the_entry_fully_pending() {
        let dir = flush_test_dir("open-first");
        block_with_directory(&dir.join(SHADERS));
        let book = book_with(dir.clone(), [pending_entry(1, 2)]);

        assert!(matches!(flush_one(&book), FlushStep::Stop));

        let locked = book.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(locked.pending.len(), 1, "the entry must still be queued");
        assert_eq!(locked.pending[0].shaders, vec![1; 20], "nothing was written, nothing is marked done");
        assert_eq!(locked.pending[0].pipeline, vec![2; 24]);
        assert_eq!(locked.jammed, [false, false], "an open failure is not a rollback failure");
        drop(locked);
        assert!(!dir.join(PIPELINES).exists(), "the second file must never be touched before the first succeeds");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_opening_the_second_file_keeps_the_first_written_without_duplicating_it() {
        let dir = flush_test_dir("open-second");
        block_with_directory(&dir.join(PIPELINES));
        let book = book_with(dir.clone(), [pending_entry(3, 4)]);

        assert!(matches!(flush_one(&book), FlushStep::Stop));
        assert_eq!(std::fs::read(dir.join(SHADERS)).unwrap(), vec![3; 20], "the shader bytes are already written");
        {
            let locked = book.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(locked.pending.len(), 1);
            assert!(locked.pending[0].shaders.is_empty(), "already written: must not be re-sent");
            assert_eq!(locked.pending[0].pipeline, vec![4; 24]);
        }

        // Retrying while still blocked must not re-append the shader bytes.
        assert!(matches!(flush_one(&book), FlushStep::Stop), "still blocked");
        assert_eq!(std::fs::read(dir.join(SHADERS)).unwrap(), vec![3; 20], "no duplicate on retry");

        std::fs::remove_dir_all(dir.join(PIPELINES)).unwrap(); // the obstruction goes away
        assert!(matches!(flush_one(&book), FlushStep::Progress));
        assert_eq!(std::fs::read(dir.join(PIPELINES)).unwrap(), vec![4; 24]);
        assert!(book.lock().unwrap_or_else(|e| e.into_inner()).pending.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An in-memory stand-in for an append-only file, used only to drive
    /// `append_with_rollback` with a write that fails after some bytes, which a
    /// real temp file cannot be made to do deterministically on demand.
    struct FakeFile {
        bytes: Vec<u8>,
        fail_after: Option<usize>,
        unrollable: bool,
    }

    impl Append for FakeFile {
        fn len(&mut self) -> std::io::Result<u64> {
            Ok(self.bytes.len() as u64)
        }
        fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            match self.fail_after {
                Some(n) => {
                    self.bytes.extend_from_slice(&bytes[..n.min(bytes.len())]);
                    Err(std::io::Error::other("synthetic mid-write failure"))
                }
                None => {
                    self.bytes.extend_from_slice(bytes);
                    Ok(())
                }
            }
        }
        fn set_len(&mut self, len: u64) -> std::io::Result<()> {
            if self.unrollable {
                return Err(std::io::Error::other("synthetic rollback failure"));
            }
            self.bytes.truncate(len as usize);
            Ok(())
        }
    }

    #[test]
    fn a_partial_write_is_rolled_back_so_a_retry_does_not_duplicate_a_torn_record() {
        let mut f = FakeFile { bytes: vec![0xAA; 5], fail_after: Some(3), unrollable: false };
        let failure = append_with_rollback(&mut f, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap_err();
        assert!(failure.rollback_error.is_none(), "a working set_len must roll back cleanly");
        assert_eq!(f.bytes, vec![0xAA; 5], "rolled back to the length from before this call, not to zero");

        // The fault is gone; retrying with the same bytes must land exactly once.
        f.fail_after = None;
        assert!(append_with_rollback(&mut f, &[1, 2, 3, 4, 5, 6, 7, 8]).is_ok());
        assert_eq!(f.bytes, [vec![0xAA; 5], vec![1, 2, 3, 4, 5, 6, 7, 8]].concat(), "exactly one copy");
    }

    #[test]
    fn a_failed_rollback_is_reported_separately_from_the_write_failure() {
        let mut f = FakeFile { bytes: Vec::new(), fail_after: Some(2), unrollable: true };
        let failure = append_with_rollback(&mut f, &[9, 9, 9, 9]).unwrap_err();
        assert!(failure.rollback_error.is_some(), "commit() uses this to jam the file instead of risking more appends");
    }

    #[test]
    fn a_jammed_file_keeps_its_pending_data_and_accepts_no_more_appends() {
        let dir = flush_test_dir("jammed");
        let book = book_with(dir.clone(), [pending_entry(1, 2)]);
        book.lock().unwrap_or_else(|e| e.into_inner()).jammed[0] = true;
        assert!(matches!(flush_one(&book), FlushStep::Stop));
        let locked = book.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(locked.pending_bytes, 44);
        assert_eq!(locked.pending.len(), 1);
        assert!(!dir.join(SHADERS).exists());
        assert!(!dir.join(PIPELINES).exists());
        drop(locked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_note_while_a_flush_is_blocked_is_not_lost_and_keeps_its_place() {
        let dir = flush_test_dir("concurrent");
        block_with_directory(&dir.join(PIPELINES));
        let book = book_with(dir.clone(), [pending_entry(1, 1)]);

        assert!(matches!(flush_one(&book), FlushStep::Stop));

        // A second thread notes an independent pipeline while the first one
        // is still stuck on a blocked `known-pipelines.bin` — the same
        // `Mutex<Book>` that already serialises `note`/`flush` in
        // production serialises this too; nothing new is introduced here.
        let adder = {
            let book = book.clone();
            std::thread::spawn(move || {
                let mut locked = book.lock().unwrap_or_else(|e| e.into_inner());
                let entry = pending_entry(2, 2);
                locked.pending_bytes += entry.shaders.len() + entry.pipeline.len();
                locked.pending.push_back(entry);
            })
        };
        adder.join().unwrap();

        {
            let locked = book.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(locked.pending.len(), 2, "the concurrent addition must not be lost");
            assert_eq!(locked.pending[1].shaders, vec![2; 20], "and must keep its place behind the stuck entry");
        }

        std::fs::remove_dir_all(dir.join(PIPELINES)).unwrap();
        assert!(matches!(flush_one(&book), FlushStep::Progress), "the stuck entry finishes first");
        assert!(matches!(flush_one(&book), FlushStep::Progress), "then the one added while it was stuck");
        assert!(book.lock().unwrap_or_else(|e| e.into_inner()).pending.is_empty());
        let shaders = [vec![1u8; 20], vec![2u8; 20]].concat();
        let pipelines = [vec![1u8; 24], vec![2u8; 24]].concat();
        assert_eq!(std::fs::read(dir.join(SHADERS)).unwrap(), shaders, "in order, no duplicates");
        assert_eq!(std::fs::read(dir.join(PIPELINES)).unwrap(), pipelines, "in order, no duplicates");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

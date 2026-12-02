//! The offline batch: every shader found goes through the translator, and
//! what it cannot handle yet is tallied (decision 0003).

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use victory_shader::emit::host::{self, Host};
use victory_shader::emit::{self, validator::Validator};
use victory_shader::structure::{self, Atom, LaneExit};
use victory_shader::{
    Container, FourCC, HwStage, NativeProgram, RootType, ShaderError, ir, native_programs,
};
use victory_shader::{io, resource};

use crate::shader::{MAX_FILE, Source, sources, sources_in};
use crate::shader_scan_index::FileIndex;

#[derive(Default)]
struct Tally {
    containers: usize,
    duplicates: usize,
    programs: usize,
    translated: usize,
    instructions: usize,
    structured: usize,
    vector: usize,
    guarded: usize,
    /// Guards that read a mask the pass cannot see into.
    opaque: usize,
    lane_branches: usize,
    uniform_branches: usize,
    tracked: usize,
    loaded: usize,
    built: usize,
    constant: usize,
    /// Descriptors and scalar accesses with a computed address term.
    dynamic: usize,
    scalar: usize,
    used: usize,
    /// Used-resource entries whose root parameter no descriptor traces
    /// to, by resource and root type.
    untraced_used: BTreeMap<String, usize>,
    /// Root parameters descriptors trace to that no used entry names.
    unlisted: usize,
    /// Vertex and pixel programs, and those whose I/O was raised.
    io_programs: usize,
    io_raised: usize,
    interpolated: usize,
    vertex_values: usize,
    /// Exports by target kind.
    exports: BTreeMap<&'static str, usize>,
    /// Exports still packed as f16 pairs after the export patch.
    compressed: usize,
    /// Vertex and pixel programs every earlier stage handled, and how far
    /// emission got with them.
    emit_programs: usize,
    emitted: usize,
    validated: usize,
    pipelines: usize,
    /// The same for compute programs.
    cs_programs: usize,
    cs_emitted: usize,
    cs_validated: usize,
    cs_pipelines: usize,
    /// The same for mesh programs.
    ms_programs: usize,
    ms_emitted: usize,
    ms_validated: usize,
    ms_pipelines: usize,
    /// Reason → programs stopped by it, and the first one.
    failed: BTreeMap<String, (usize, String)>,
    /// With `--list`: one line per program and outcome.
    list: bool,
    lines: Vec<String>,
}

impl Tally {
    fn fail(&mut self, reason: String, example: impl FnOnce() -> String) {
        if self.list {
            let e = example();
            self.lines.push(format!("{e}  {reason}"));
            self.failed.entry(reason).or_insert((0, e)).0 += 1;
            return;
        }
        self.failed
            .entry(reason)
            .or_insert_with(|| (0, example()))
            .0 += 1;
    }

    fn merge(&mut self, other: Tally) {
        self.containers += other.containers;
        self.duplicates += other.duplicates;
        self.programs += other.programs;
        self.translated += other.translated;
        self.instructions += other.instructions;
        self.structured += other.structured;
        self.vector += other.vector;
        self.guarded += other.guarded;
        self.opaque += other.opaque;
        self.lane_branches += other.lane_branches;
        self.uniform_branches += other.uniform_branches;
        self.tracked += other.tracked;
        self.loaded += other.loaded;
        self.built += other.built;
        self.constant += other.constant;
        self.dynamic += other.dynamic;
        self.scalar += other.scalar;
        self.used += other.used;
        for (k, n) in other.untraced_used {
            *self.untraced_used.entry(k).or_default() += n;
        }
        self.unlisted += other.unlisted;
        self.io_programs += other.io_programs;
        self.io_raised += other.io_raised;
        self.interpolated += other.interpolated;
        self.vertex_values += other.vertex_values;
        self.compressed += other.compressed;
        self.emit_programs += other.emit_programs;
        self.emitted += other.emitted;
        self.validated += other.validated;
        self.pipelines += other.pipelines;
        self.cs_programs += other.cs_programs;
        self.cs_emitted += other.cs_emitted;
        self.cs_validated += other.cs_validated;
        self.cs_pipelines += other.cs_pipelines;
        self.ms_programs += other.ms_programs;
        self.ms_emitted += other.ms_emitted;
        self.ms_validated += other.ms_validated;
        self.ms_pipelines += other.ms_pipelines;
        for (k, n) in other.exports {
            *self.exports.entry(k).or_default() += n;
        }
        self.lines.extend(other.lines);
        for (reason, (n, example)) in other.failed {
            self.failed.entry(reason).or_insert((0, example)).0 += n;
        }
    }
}

/// Emitted shaders by label, shared between threads.
type Kept = std::sync::Arc<Mutex<Vec<(String, emit::HostShader)>>>;

/// The optional checks after emission, one set per thread.
struct Checks {
    /// Shaders named in `VICTORY_PAIRS` (`vs+ps,...`, label substrings),
    /// kept to build those pipelines after the walk.
    keep: Option<Kept>,
    validator: Option<Validator>,
    host: Option<(Host, emit::HostShader)>,
}

/// `translate --warm <file>`: the containers whose hash the file names are
/// translated into the run's shader cache, on `jobs` threads; nothing is
/// made on the GPU. A run of the title then finds them there instead of
/// translating each at its first use.
pub fn warm(paths: Vec<PathBuf>, file: &Path, jobs: Option<usize>) -> Result<()> {
    // `--warm all`: every container found, whatever its hash.
    let all = file.as_os_str() == "all";
    let mut wanted: HashSet<String> = HashSet::new();
    if !all {
        let text = std::fs::read_to_string(file)?;
        for line in text.lines() {
            for word in line.split(|c: char| !c.is_ascii_hexdigit()) {
                if word.len() == 16 {
                    wanted.insert(word.to_ascii_lowercase());
                }
            }
        }
        anyhow::ensure!(!wanted.is_empty(), "no 16-digit shader hash in {}", file.display());
    }
    // `VICTORY_WARM_SECONDS=<n>`: stop taking new shaders after n seconds
    // (what is done stays in the cache; the next warm-up goes on from there).
    let limit = std::env::var("VICTORY_WARM_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok());
    let cfg = victory_core::Config::load()?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let paths = crate::default_paths(paths)?;
    let threads = jobs.unwrap_or(4).max(1);
    let began = std::time::Instant::now();
    let done = Mutex::new(HashSet::new());
    let counts = [const { AtomicUsize::new(0) }; 5];
    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let jobs = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(jobs.len()) {
                    s.spawn(|| {
                        while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let Some(bytes) = job.bytes() else {
                                continue;
                            };
                            let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
                            if limit.is_some_and(|n| began.elapsed().as_secs() >= n) {
                                counts[3].fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            if (!all && !wanted.contains(&hash)) || !lock(&done).insert(hash) {
                                continue;
                            }
                            let n = counts[4].fetch_add(1, Ordering::Relaxed) + 1;
                            if n.is_multiple_of(1000) {
                                println!("warm-up      {n} shaders so far, {:.0} s", began.elapsed().as_secs_f64());
                            }
                            let which = match victory_hle::modules::d3d12x::warm_shader(&bytes) {
                                Ok(true) => 0,
                                Ok(false) => 1,
                                Err(_) => 2,
                            };
                            counts[which].fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
        }
    }
    let [translated, there, failed] = [0, 1, 2].map(|i| counts[i].load(Ordering::Relaxed));
    let asked = if all { "all".to_owned() } else { wanted.len().to_string() };
    let stopped = if counts[3].load(Ordering::Relaxed) > 0 { " (stopped at the time limit)" } else { "" };
    println!(
        "warm-up      {asked} hashes asked, {} found: {translated} translated now, {there} in the cache already, {failed} do not translate; {:.1} s on {threads} threads{stopped}",
        translated + there + failed,
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

pub fn run(
    paths: Vec<PathBuf>,
    validate: bool,
    pipelines: bool,
    list: bool,
    jobs: Option<usize>,
) -> Result<()> {
    // Dumped shaders and validator reports are game-derived (rule #1).
    if let Some(dir) = std::env::var_os("VICTORY_EMIT_DUMP") {
        victory_core::ensure_outside_repo(Path::new(&dir))?;
    }
    let paths = crate::default_paths(paths)?;
    // `VICTORY_HOST_MAX_WAVE=32`: translate as for a host whose waves have
    // at most 32 lanes (as the runtime does on such a card).
    if let Some(n) = std::env::var("VICTORY_HOST_MAX_WAVE").ok().and_then(|v| v.parse().ok()) {
        victory_shader::emit::set_host_max_wave(n);
    }
    // `VICTORY_HOST_RDNA=1`: as for an AMD RDNA card (`VICTORY_RDNA_FLOAT`).
    victory_shader::emit::set_host_rdna(std::env::var_os("VICTORY_HOST_RDNA").is_some_and(|v| v == "1"));
    let dll = validate.then(Validator::default_path).flatten();
    if validate {
        Validator::load(dll.as_deref()).map_err(anyhow::Error::msg)?;
        println!(
            "validator    {}",
            dll.as_ref()
                .map_or("dxil.dll".into(), |p| p.display().to_string())
        );
    }
    if pipelines {
        Host::new(false).map_err(anyhow::Error::msg)?;
    }
    let pairs: Vec<(String, String)> = std::env::var("VICTORY_PAIRS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| p.split_once('+'))
        .map(|(v, p)| (v.trim().to_owned(), p.trim().to_owned()))
        .collect();
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let threads =
        jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let seen = Mutex::new(HashSet::new());
    let total = Mutex::new(Tally::default());
    for root in &paths {
        for entry in walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let jobs = sources(&data);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(jobs.len()) {
                    s.spawn(|| {
                        let mut t = Tally {
                            list,
                            ..Tally::default()
                        };
                        let mut checks = Checks {
                            keep: (!pairs.is_empty()).then(|| kept.clone()),
                            validator: validate
                                .then(|| Validator::load(dll.as_deref()).ok())
                                .flatten(),
                            host: pipelines
                                .then(|| Host::new(false).ok().map(|h| (h, host::stub_ps())))
                                .flatten(),
                        };
                        while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            translate(job, entry.path(), &seen, &mut t, &mut checks);
                        }
                        lock(&total).merge(t);
                    });
                }
            });
        }
    }
    let t = total.into_inner().unwrap_or_else(|e| e.into_inner());
    println!(
        "containers   {} ({} duplicates skipped)",
        t.containers, t.duplicates
    );
    println!(
        "programs     {} translated of {} ({} IR instructions)",
        t.translated, t.programs, t.instructions
    );
    println!(
        "structured   {} of {} ({} vector instructions, {} guarded, {} on opaque masks; \
         branches {} per lane, {} uniform)",
        t.structured,
        t.translated,
        t.vector,
        t.guarded,
        t.opaque,
        t.lane_branches,
        t.uniform_branches
    );
    println!(
        "resources    {} of {} tracked (descriptors {} loaded, {} built, {} constant; \
         {} scalar accesses; {} with a computed term)",
        t.tracked, t.translated, t.loaded, t.built, t.constant, t.scalar, t.dynamic
    );
    println!(
        "  used-resource entries {}: {} not traced {:?}; {} traced parameters not listed",
        t.used,
        t.untraced_used.values().sum::<usize>(),
        t.untraced_used,
        t.unlisted
    );
    println!(
        "I/O          {} of {} vertex and pixel programs raised ({} interpolations, \
         {} vertex values; exports {:?}, {} still f16 pairs)",
        t.io_raised, t.io_programs, t.interpolated, t.vertex_values, t.exports, t.compressed
    );
    println!(
        "DXIL         {} emitted of {} vertex and pixel programs; {} validated, {} pipelines",
        t.emitted, t.emit_programs, t.validated, t.pipelines
    );
    println!(
        "             {} emitted of {} compute programs; {} validated, {} pipelines",
        t.cs_emitted, t.cs_programs, t.cs_validated, t.cs_pipelines
    );
    println!(
        "             {} emitted of {} mesh programs; {} validated, {} pipelines",
        t.ms_emitted, t.ms_programs, t.ms_validated, t.ms_pipelines
    );
    if !pairs.is_empty() {
        let host = Host::new(false).map_err(anyhow::Error::msg)?;
        let kept = lock(&kept);
        let find = |name: &str| kept.iter().find(|(l, _)| l.contains(name));
        for (v, p) in &pairs {
            let made = match (find(v), find(p)) {
                (Some((_, vs)), Some((_, ps))) => if vs.stage == HwStage::Ms {
                    host.mesh_pipeline(vs, ps)
                } else {
                    host.pipeline(vs, ps)
                }
                .map(|_| "pipeline created".to_owned())
                .unwrap_or_else(|e| e),
                _ => "not emitted".to_owned(),
            };
            println!("pair {v} + {p}: {made}");
        }
    }
    let mut lines = t.lines;
    lines.sort();
    for l in lines {
        println!("{l}");
    }
    let mut failed: Vec<_> = t.failed.into_iter().collect();
    failed.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (reason, (n, example)) in failed {
        println!("  {n:>7}  {reason}  (e.g. {example})");
    }
    Ok(())
}

/// Skip known texture, media, and metadata packs that cannot contain shader containers.
fn may_hold_shaders(path: &std::path::Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        None => true,
        Some(ext) => !matches!(
            ext.to_ascii_lowercase().as_str(),
            "ttpf"
                | "png"
                | "jpg"
                | "jpeg"
                | "dds"
                | "bik"
                | "bk2"
                | "wem"
                | "bnk"
                | "xml"
                | "pri"
                | "config"
                | "alignmentchunk"
        ),
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ScanCounts {
    files: usize,
    indexed: usize,
    bytes_read: u64,
    translated: usize,
    cached: usize,
    failed: usize,
    unreadable: usize,
    oversized: usize,
    corrupt: usize,
}

impl ScanCounts {
    fn ready(&self) -> usize {
        self.translated + self.cached
    }

    fn report(&self) {
        // Stable progress record consumed by Coastline; ready never includes
        // a rejected translation, failed cache write or corrupt packed record.
        println!(
            "shader scan: files={} ready={} translated={} cached={} failed={} unreadable={} oversized={} corrupt={} indexed={} bytes_read={}",
            self.files, self.ready(), self.translated, self.cached, self.failed,
            self.unreadable, self.oversized, self.corrupt, self.indexed, self.bytes_read
        );
    }
}

struct ScanState {
    counts: ScanCounts,
    failures: BTreeMap<String, (usize, String)>,
    last_progress: std::time::Instant,
}

impl ScanState {
    fn progress(&mut self) {
        if self.last_progress.elapsed() >= std::time::Duration::from_secs(1) {
            self.counts.report();
            self.last_progress = std::time::Instant::now();
        }
    }
}

fn validate_scan_roots(paths: &[PathBuf]) -> Result<()> {
    anyhow::ensure!(!paths.is_empty(), "no shader scan paths given");
    for root in paths {
        let metadata = std::fs::metadata(root)
            .with_context(|| format!("opening shader scan path {}", root.display()))?;
        anyhow::ensure!(
            metadata.is_dir() || metadata.is_file(),
            "shader scan path is not a file or directory: {}", root.display()
        );
        if metadata.is_dir() {
            // WalkDir reports enumeration failures as iterator entries. Check
            // the selected root explicitly instead of treating it as no shaders.
            let _ = std::fs::read_dir(root)
                .with_context(|| format!("enumerating shader scan directory {}", root.display()))?;
        }
    }
    Ok(())
}

struct ScanFile {
    blocks: Vec<Vec<u8>>,
    packed: bool,
    indexed: bool,
    save_index: Option<FileIndex>,
}

fn open_scan_file(path: &Path, index_dir: Option<&Path>, full_scan: bool) -> std::io::Result<Option<ScanFile>> {
    let mut file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.len() > MAX_FILE {
        return Ok(None);
    }
    // Opening and publishing an index is more expensive than scanning a small file.
    let index = index_dir.filter(|_| metadata.len() >= 64 << 10)
        .and_then(|dir| FileIndex::new(dir, path, &file, &metadata));
    if !full_scan
        && let Some(index) = &index
        && let Some(ranges) = index.load()
        && let Ok(blocks) = ranges.read(&mut file)
        && index.unchanged(&file)
    {
        return Ok(Some(ScanFile { blocks, packed: ranges.packed, indexed: true, save_index: None }));
    }
    // Reopen the scan from byte zero if a file was edited while reading its index.
    file.seek(SeekFrom::Start(0))?;
    let mut data = Vec::new();
    data.try_reserve_exact(metadata.len() as usize).map_err(std::io::Error::other)?;
    (&mut file).take(MAX_FILE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_FILE {
        return Ok(None);
    }
    let packed = victory_game::sgd5::is_sgd5(&data);
    let save_index = index.filter(|index| index.unchanged(&file));
    Ok(Some(ScanFile { blocks: vec![data], packed, indexed: false, save_index }))
}

fn scan_precompile(
    paths: &[PathBuf],
    threads: usize,
    index_dir: Option<&Path>,
    full_scan: bool,
    compile: impl Fn(&[u8]) -> std::result::Result<bool, String> + Sync,
) -> Result<ScanState> {
    anyhow::ensure!(threads > 0, "shader scan needs at least one worker");
    validate_scan_roots(paths)?;
    let seen = Mutex::new(HashSet::new());
    let state = Mutex::new(ScanState {
        counts: ScanCounts::default(),
        failures: BTreeMap::new(),
        last_progress: std::time::Instant::now(),
    });
    lock(&state).counts.report();
    for root in paths {
        for entry in walkdir::WalkDir::new(root) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.depth() == 0 => {
                    return Err(error).with_context(|| format!("enumerating shader scan path {}", root.display()));
                }
                Err(error) => {
                    eprintln!("shader scan could not enumerate a descendant: {error}");
                    let mut state = lock(&state);
                    state.counts.unreadable += 1;
                    state.progress();
                    continue;
                }
            };
            if !entry.file_type().is_file() || !may_hold_shaders(entry.path()) {
                continue;
            }
            let file = match open_scan_file(entry.path(), index_dir, full_scan) {
                Ok(Some(file)) => file,
                Ok(None) => {
                    let mut state = lock(&state);
                    state.counts.oversized += 1;
                    state.progress();
                    continue;
                }
                Err(error) if entry.depth() == 0 => {
                    return Err(error).with_context(|| format!("reading shader scan file {}", entry.path().display()));
                }
                Err(error) => {
                    eprintln!("shader scan could not read {}: {error}", entry.path().display());
                    let mut state = lock(&state);
                    state.counts.unreadable += 1;
                    state.progress();
                    continue;
                }
            };
            {
                let mut state = lock(&state);
                state.counts.files += 1;
                state.counts.indexed += usize::from(file.indexed);
                state.counts.bytes_read += file.blocks.iter().map(|block| block.len() as u64).sum::<u64>();
                state.progress();
            }
            let jobs: Vec<_> = file.blocks.iter().flat_map(|block| sources_in(block, file.packed)).collect();
            if let Some(index) = &file.save_index
                && let Err(error) = index.save(&jobs, file.packed)
            {
                eprintln!("shader scan could not save the index for {}: {error}", entry.path().display());
            }
            let next = AtomicUsize::new(0);
            let work = || {
                while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Some(bytes) = job.bytes() else {
                        let mut state = lock(&state);
                        state.counts.corrupt += 1;
                        state.progress();
                        continue;
                    };
                    let hash = blake3::hash(&bytes);
                    if !lock(&seen).insert(hash) {
                        continue;
                    }
                    let outcome = compile(&bytes);
                    let mut state = lock(&state);
                    match outcome {
                        Ok(true) => state.counts.cached += 1,
                        Ok(false) => state.counts.translated += 1,
                        Err(why) => {
                            state.counts.failed += 1;
                            state.failures.entry(why).or_insert_with(|| (0, hash.to_hex()[..16].to_owned())).0 += 1;
                        }
                    }
                    state.progress();
                }
            };
            let workers = threads.min(jobs.len());
            if workers == 1 {
                work();
            } else if workers > 1 {
                std::thread::scope(|s| {
                    for _ in 1..workers {
                        s.spawn(work);
                    }
                    work();
                });
            }
        }
    }
    let state = state.into_inner().unwrap_or_else(|e| e.into_inner());
    state.counts.report();
    Ok(state)
}

/// Every shader found into the cache runs translate from.
pub fn precompile(paths: Vec<PathBuf>, jobs: Option<usize>, full_scan: bool) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    validate_scan_roots(&paths)?;
    let cfg = victory_core::Config::load()?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let index_dir = match cfg.cache_subdir("shader-scan") {
        Ok(dir) => Some(dir),
        Err(error) => {
            eprintln!("shader scan index unavailable: {error}");
            None
        }
    };
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let started = std::time::Instant::now();
    let state = scan_precompile(&paths, threads, index_dir.as_deref(), full_scan, victory_hle::modules::d3d12x::precompile)?;
    println!(
        "{} shaders ready ({} translated now, {} reused), {} failed, {:.0} s; {} unreadable entries, {} oversized files, {} corrupt records",
        state.counts.ready(), state.counts.translated, state.counts.cached,
        state.counts.failed,
        started.elapsed().as_secs_f64(),
        state.counts.unreadable, state.counts.oversized, state.counts.corrupt
    );
    for (why, (n, hash)) in state.failures {
        println!("  {n:>5}  {why}  (e.g. {hash})");
    }
    Ok(())
}

fn translate(
    source: &Source,
    path: &Path,
    seen: &Mutex<HashSet<blake3::Hash>>,
    t: &mut Tally,
    checks: &mut Checks,
) {
    let example = || format!("{}{}", path.display(), source.label());
    let Some(bytes) = source.bytes() else {
        return t.fail("corrupt record".into(), example);
    };
    // The hash a run's log names the shader by (`hash=` in "first bind",
    // "shader does not translate", "host pipeline refused").
    let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
    // Diagnostics: `VICTORY_TRANSLATE_ONLY=<hash prefix>,...` translates
    // those containers alone.
    static ONLY: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let only = ONLY.get_or_init(|| {
        std::env::var("VICTORY_TRANSLATE_ONLY")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_lowercase())
            .filter(|h| !h.is_empty())
            .collect()
    });
    if !only.is_empty() && !only.iter().any(|o| hash.starts_with(o.as_str())) {
        return;
    }
    let example = || format!("{}{} #{hash}", path.display(), source.label());
    t.containers += 1;
    let Ok(container) = Container::parse(&bytes) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    let Some(dxil) = container.part(FourCC::DXIL).or(container.part(FourCC::ACCC)).map(|p| p.data) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    // `~`: the hash of the code alone; containers that differ only around
    // it are translated once, the others listed as duplicates of it.
    let code = blake3::hash(dxil);
    let code8 = code.to_hex()[..8].to_owned();
    let example = || format!("{} ~{code8}", example());
    // `VICTORY_DUMP_MATCH=<dir>;<text>|<text>...`: the containers whose
    // line holds one of the texts (a name, `#hash`), as the title has them.
    if let Ok(spec) = std::env::var("VICTORY_DUMP_MATCH")
        && let Some((dir, texts)) = spec.split_once(';')
    {
        let line = example();
        if texts.split('|').any(|text| !text.is_empty() && line.contains(text)) {
            let name: String = source
                .label()
                .chars()
                .skip_while(|c| *c != ' ')
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(70)
                .collect();
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(std::path::Path::new(dir).join(format!("{name}.{hash}.cdxil")), &bytes[..]);
        }
    }
    if !lock(seen).insert(code) {
        t.duplicates += 1;
        if t.list {
            t.lines.push(format!("{}  duplicate", example()));
        }
        return;
    }
    let programs = match native_programs(dxil) {
        Ok(p) => p,
        Err(e) => return t.fail(e.to_string(), example),
    };
    // `VICTORY_FAIL_DUMP=<dir>`: the first 3 containers of each failure reason, as the title
    // has them (`.cdxil`), to work on a translator gap offline
    let dump = std::env::var_os("VICTORY_FAIL_DUMP");
    let before: Option<BTreeMap<String, usize>> = dump.as_ref().map(|_| t.failed.iter().map(|(k, v)| (k.clone(), v.0)).collect());
    translate_programs(&container, programs, &example, t, checks);
    if let (Some(dir), Some(before)) = (dump, before) {
        for (reason, (n, _)) in &t.failed {
            let was = before.get(reason).copied().unwrap_or(0);
            if *n > was && was < 3 {
                let stem: String = reason.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(60).collect();
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{stem}_{was}.cdxil")), &bytes[..]);
            }
        }
    }
}

fn translate_programs(container: &Container, programs: Vec<NativeProgram>, example: &dyn Fn() -> String, t: &mut Tally, checks: &mut Checks) {
    for p in programs {
        t.programs += 1;
        match victory_shader::spill::build(&p) {
            Ok(program) => {
                t.translated += 1;
                t.instructions += program.blocks.iter().map(|b| b.insts.len()).sum::<usize>();
                // Per-lane descriptors are traced on the per-lane form; its
                // failure is listed after the resources' and I/O's.
                let structured = structure::structure(&program);
                let lanes = structured.as_ref().ok();
                let res = match resource::track(&program, &p.layout, p.stage, lanes) {
                    Ok(r) => {
                        tally_resources(&p, &r, t);
                        Some(r)
                    }
                    Err(ShaderError::Unsupported { offset, what }) => {
                        t.fail(format!("resources: {what}"), || {
                            format!("{} {:?} at {offset:#x}", example(), p.stage)
                        });
                        None
                    }
                    Err(e) => {
                        t.fail(e.to_string(), || format!("{} {:?}", example(), p.stage));
                        None
                    }
                };
                let graphics = matches!(p.stage, HwStage::Vs | HwStage::Ps);
                let compute = p.stage == HwStage::Cs;
                let mut raised = None;
                if graphics || compute || p.stage == HwStage::Ms {
                    t.io_programs += usize::from(graphics);
                    match io::raise(&program, &p) {
                        Ok(r) => {
                            if graphics {
                                tally_io(&r, t);
                            }
                            raised = Some(r);
                        }
                        Err(ShaderError::Unsupported { offset, what }) => t
                            .fail(format!("I/O: {what}"), || {
                                format!("{} {:?} at {offset:#x}", example(), p.stage)
                            }),
                        Err(e) => t.fail(e.to_string(), || format!("{} {:?}", example(), p.stage)),
                    }
                }
                let structured = match structured {
                    Ok(s) => {
                        tally_structured(&program, &s, t);
                        Some(s)
                    }
                    Err(e) => {
                        let reason = match e {
                            ShaderError::Unsupported { what, .. } => format!("structure: {what}"),
                            ShaderError::Isa { reason, .. } => format!("structure: {reason}"),
                            e => e.to_string(),
                        };
                        t.fail(reason, || format!("{} {:?}", example(), p.stage));
                        None
                    }
                };
                if let (Some(r), Some(i), Some(s)) = (res, raised, structured) {
                    let label = || format!("{} {:?}", example(), p.stage);
                    *counter(t, p.stage, 0) += 1;
                    match emit::emit(container, &p, &program, &s, &i, &r) {
                        Ok(shader) => {
                            census_line(&label(), &p, &program, &shader);
                            *counter(t, p.stage, 1) += 1;
                            check(shader, t, checks, label);
                        }
                        Err(ShaderError::Unsupported { offset, what }) => t
                            .fail(format!("emit: {what}"), || {
                                format!("{} at {offset:#x}", label())
                            }),
                        Err(e) => t.fail(format!("emit: {e}"), label),
                    }
                }
            }
            Err(e) => {
                let reason = match e {
                    ShaderError::Unsupported { what, .. } => format!("unsupported: {what}"),
                    e => e.to_string(),
                };
                t.fail(reason, || format!("{} {:?}", example(), p.stage));
            }
        }
    }
}

/// `VICTORY_SHADER_CENSUS=<file>`: one line per emitted program, appended:
/// its label, the console program's instructions by encoding class (a
/// static count of the whole program, not of one thread's path), and the
/// host module's instructions by kind (`emit::census::KINDS`).
fn census_line(label: &str, native: &NativeProgram, p: &ir::Program, shader: &emit::HostShader) {
    use std::io::Write;
    use victory_shader::gfx10::Fields;
    static OUT: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let Some(out) = OUT.get_or_init(|| {
        let path = std::env::var_os("VICTORY_SHADER_CENSUS")?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Mutex::new(file))
    }) else {
        return;
    };
    let Some(census) = emit::census::take(&shader.dxil) else {
        return;
    };
    // total, vector, scalar, descriptor loads, buffer and memory, image, LDS, control, other
    let mut console = [0u32; 9];
    for inst in p.blocks.iter().flat_map(|b| &b.insts) {
        console[0] += 1;
        let k = match &inst.fields {
            Fields::Valu(_) => 1,
            Fields::Sop { .. } => 2,
            Fields::Smem { .. } => 3,
            Fields::Buffer { .. } | Fields::Flat { .. } => 4,
            Fields::Image { .. } => 5,
            Fields::Ds { .. } => 6,
            Fields::Sopp { .. } => 7,
            _ => 8,
        };
        console[k] += 1;
    }
    let mut line = format!("{label}\twave64={}", u8::from(native.wave64));
    for (name, n) in ["c_total", "c_valu", "c_sop", "c_smem", "c_buffer", "c_image", "c_ds", "c_sopp", "c_other"].iter().zip(console) {
        line.push_str(&format!("\t{name}={n}"));
    }
    for (name, n) in emit::census::KINDS.iter().zip(census.counts) {
        line.push_str(&format!("\t{name}={n}"));
    }
    line.push('\n');
    let _ = lock(out).write_all(line.as_bytes());
}

/// Validates an emitted shader if asked to.
fn check(
    mut shader: emit::HostShader,
    t: &mut Tally,
    checks: &mut Checks,
    label: impl Fn() -> String,
) {
    if let Some(keep) = &checks.keep {
        lock(keep).push((label(), shader.clone()));
    }
    // With `--list`: a hash of the module and of what the host binds for it,
    // to show which shaders a change to the translator touches.
    if t.list {
        let hash = blake3::hash(format!("{shader:?}").as_bytes()).to_hex();
        t.lines.push(format!("{}  emitted {}", label(), &hash[..16]));
    }
    // `VICTORY_EMIT_DUMP` with `--list`: every emitted shader as a file.
    if t.list
        && let Ok(dir) = std::env::var("VICTORY_EMIT_DUMP")
    {
        let name: String = label()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let _ = std::fs::write(
            format!("{dir}/{}.dxil", &name[name.len().saturating_sub(100)..]),
            &shader.dxil,
        );
    }
    if let Some((h, stub_ps)) = &checks.host {
        let made = match shader.stage {
            HwStage::Vs => h.pipeline(&shader, stub_ps).map(drop),
            HwStage::Cs => h.compute_pipeline(&shader).map(drop),
            HwStage::Ms => h.mesh_pipeline(&shader, stub_ps).map(drop),
            _ => host::stub_vs(&shader).and_then(|vs| h.pipeline(&vs, &shader).map(drop)),
        };
        match made {
            Ok(()) => {
                *counter(t, shader.stage, 3) += 1;
                if t.list {
                    t.lines.push(format!("{}  pipeline created", label()));
                }
            }
            Err(e) => t.fail(format!("pipeline: {e}"), &label),
        }
    }
    let Some(v) = checks.validator.as_mut() else {
        if t.list && checks.host.is_none() {
            t.lines.push(format!("{}  emitted", label()));
        }
        return;
    };
    match v.validate(&mut shader.dxil) {
        Ok(()) => {
            *counter(t, shader.stage, 2) += 1;
            if t.list {
                t.lines.push(format!("{}  validated", label()));
            }
        }
        Err(text) => {
            let first = text
                .lines()
                .find(|l| l.contains("error"))
                .unwrap_or(text.lines().next().unwrap_or(""))
                .to_owned();
            if let Ok(dir) = std::env::var("VICTORY_EMIT_DUMP") {
                let n = t
                    .failed
                    .get(&format!("validator: {first}"))
                    .map_or(0, |f| f.0);
                if n < 3 {
                    let name = format!(
                        "{dir}/{}_{n}",
                        first
                            .chars()
                            .filter(char::is_ascii_alphanumeric)
                            .take(40)
                            .collect::<String>()
                    );
                    let _ = std::fs::write(format!("{name}.dxil"), &shader.dxil);
                    let _ = std::fs::write(format!("{name}.txt"), format!("{}\n{text}", label()));
                }
            }
            t.fail(format!("validator: {first}"), label);
        }
    }
}

/// Emission counts of `stage`'s kind: 0 programs, 1 emitted, 2 validated,
/// 3 pipelines.
fn counter(t: &mut Tally, stage: HwStage, k: usize) -> &mut usize {
    let [a, b, c, d] = match stage {
        HwStage::Cs => [
            &mut t.cs_programs,
            &mut t.cs_emitted,
            &mut t.cs_validated,
            &mut t.cs_pipelines,
        ],
        HwStage::Ms => [
            &mut t.ms_programs,
            &mut t.ms_emitted,
            &mut t.ms_validated,
            &mut t.ms_pipelines,
        ],
        _ => [
            &mut t.emit_programs,
            &mut t.emitted,
            &mut t.validated,
            &mut t.pipelines,
        ],
    };
    [a, b, c, d].into_iter().nth(k).expect("0 to 3")
}

fn tally_io(r: &io::Io, t: &mut Tally) {
    t.io_raised += 1;
    for (_, i) in &r.interps {
        match i {
            io::Interp::Interpolated { .. } => t.interpolated += 1,
            io::Interp::Vertex { .. } => t.vertex_values += 1,
            io::Interp::Weighted { .. } => t.interpolated += 1,
        }
    }
    for e in &r.exports {
        let kind = match e.target {
            io::Target::Color(_) => "color",
            io::Target::Depth => "depth",
            io::Target::Null => "null",
            io::Target::Position(_) => "position",
            io::Target::Param { .. } => "param",
            io::Target::Unread => "unread param",
            io::Target::Primitive => "primitive",
            io::Target::PrimitiveParam { .. } => "primitive param",
        };
        *t.exports.entry(kind).or_default() += 1;
        t.compressed += usize::from(e.compressed);
    }
}

fn tally_resources(p: &NativeProgram, r: &resource::Resources, t: &mut Tally) {
    t.tracked += 1;
    t.scalar += r.scalar.len();
    t.dynamic += r.scalar.iter().filter(|s| s.1.dynamic.is_some()).count();
    let address = |load| r.scalar.iter().find(|s| s.0 == load).map(|s| s.1);
    let mut traced = HashSet::new();
    for leaf in r.descriptors.iter().flat_map(|d| d.source.leaves()) {
        let a = match *leaf {
            resource::Source::Loaded { load, .. } | resource::Source::Fetched { load, .. } => {
                t.loaded += 1;
                address(load)
            }
            resource::Source::Built { address, .. } => {
                t.built += 1;
                t.dynamic += usize::from(address.dynamic.is_some());
                Some(address)
            }
            resource::Source::Constant(_) => {
                t.constant += 1;
                None
            }
            resource::Source::Phi { .. }
            | resource::Source::Select { .. }
            | resource::Source::Lanes { .. }
            | resource::Source::LanePhi { .. } => {
                unreachable!("leaves are no phis, selects or per-lane choices")
            }
        };
        // Heaps hold dynamic resources, which no used entry lists; code
        // tables are no root parameter.
        if let Some(a) = a
            && a.param != resource::CODE
            && !matches!(
                p.layout[a.param].root,
                RootType::ResourceHeap | RootType::SamplerHeap
            )
        {
            traced.insert(p.layout[a.param].user_data);
        }
    }
    // Root constants are listed as a CBV, read straight from the SGPRs.
    traced.extend(
        r.params
            .iter()
            .map(|&(_, param, _)| &p.layout[param])
            .filter(|l| l.root == RootType::Constants)
            .map(|l| l.user_data),
    );
    let listed: HashSet<u8> = p.used.iter().map(|u| u.user_data).collect();
    t.used += p.used.len();
    // Immediate samplers are literals in the code: the distinct sampler
    // values (decoded) are matched against the listed entries, which do not
    // say which value is whose.
    let mut values: Vec<emit::StaticSampler> = Vec::new();
    for d in r
        .descriptors
        .iter()
        .filter(|d| d.role == resource::Role::Sampler)
    {
        for leaf in d.source.leaves() {
            if let resource::Source::Constant(words) = leaf
                && let Ok(w) = <[u32; 4]>::try_from(&words[..words.len().min(4)])
            {
                let s = emit::StaticSampler::from_words(w);
                if !values.contains(&s) {
                    values.push(s);
                }
            }
        }
    }
    // Engines often declare equal samplers at several registers, so equal
    // values may stand for several entries, but never more values than
    // entries.
    let immediate = p
        .used
        .iter()
        .filter(|u| u.root == RootType::ImmediateSampler)
        .count();
    let samplers_match = !values.is_empty() && values.len() <= immediate;
    let matched = |u: &&victory_shader::UsedResource| {
        if u.root == RootType::ImmediateSampler {
            samplers_match
        } else {
            traced.contains(&u.user_data)
        }
    };
    for u in p.used.iter().filter(|u| !matched(u)) {
        *t.untraced_used
            .entry(format!("{:?} via {:?}", u.kind, u.root))
            .or_default() += 1;
    }
    t.unlisted += traced.difference(&listed).count();
}

fn tally_structured(program: &ir::Program, s: &structure::Structured, t: &mut Tally) {
    t.structured += 1;
    for (block, guards) in program.blocks.iter().zip(&s.guards) {
        t.vector += block
            .insts
            .iter()
            .filter(|i| i.read(ir::Reg::S(ir::EXEC)).is_some())
            .count();
        for &g in guards.iter().flatten() {
            t.guarded += 1;
            let support = s.bools.support(g);
            t.opaque += usize::from(support.iter().any(|a| matches!(a, Atom::Opaque(_))));
        }
    }
    for exit in &s.exits {
        if let LaneExit::Branch { when, .. } = *exit {
            if s.bools
                .support(when)
                .iter()
                .all(|a| matches!(a, Atom::Uniform(_)))
            {
                t.uniform_branches += 1;
            } else {
                t.lane_branches += 1;
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    struct ScanDirectory(std::path::PathBuf);

    impl ScanDirectory {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("victory-shader-scan-{}-{unique}-{next}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for ScanDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn empty_container(id: u8) -> Vec<u8> {
        // An independently valid 32-byte DXBC header with no parts. Its hash
        // differs by checksum bytes; the injected compiler supplies outcomes.
        let mut bytes = b"DXBC\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\0\0\0\x20\0\0\0\0\0\0\0".to_vec();
        bytes[4] = id;
        bytes
    }

    #[test]
    fn shader_scan_counts_new_cached_and_failed_unique_containers() {
        let dir = ScanDirectory::new();
        let first = empty_container(1);
        let second = empty_container(2);
        let third = empty_container(3);
        let carrier = [b"header".as_slice(), &first, &first, &second, &third, b"tail"].concat();
        let bytes_read = (carrier.len() + first.len()) as u64;
        std::fs::write(dir.0.join("container.bin"), carrier).unwrap();
        std::fs::write(dir.0.join("duplicate.bin"), &first).unwrap();
        std::fs::write(dir.0.join("texture.PNG"), empty_container(4)).unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let state = super::scan_precompile(std::slice::from_ref(&dir.0), 4, None, false, |bytes| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match bytes[4] {
                1 => Ok(false),
                2 => Ok(true),
                3 => Err("unsupported fixture".to_owned()),
                _ => panic!("a filtered media file reached the compiler"),
            }
        }).unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(state.counts, super::ScanCounts {
            files: 2, bytes_read, translated: 1, cached: 1, failed: 1, ..Default::default()
        });
        assert_eq!(state.counts.ready(), 2);
        assert_eq!(state.failures["unsupported fixture"].0, 1);
    }

    #[test]
    fn shader_scan_cache_write_failure_is_not_counted_as_ready() {
        let dir = ScanDirectory::new();
        let path = dir.0.join("shader.bin");
        std::fs::write(&path, empty_container(1)).unwrap();
        let state = super::scan_precompile(&[path], 1, None, false, |_| Err("writing shader cache entry fixture: access denied".to_owned())).unwrap();
        assert_eq!(state.counts.ready(), 0);
        assert_eq!(state.counts.failed, 1);
        assert_eq!(state.failures["writing shader cache entry fixture: access denied"].0, 1);
    }

    #[test]
    fn shader_scan_rejects_missing_roots_and_zero_workers() {
        let dir = ScanDirectory::new();
        let missing = dir.0.join("missing");
        let error = super::scan_precompile(&[missing], 1, None, false, |_| panic!("compiler must not start")).err().unwrap();
        assert!(error.to_string().contains("opening shader scan path"), "{error}");
        let error = super::scan_precompile(&[dir.0.clone()], 0, None, false, |_| panic!("compiler must not start")).err().unwrap();
        assert!(error.to_string().contains("at least one worker"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn shader_scan_reports_locked_descendant_without_claiming_a_shader() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = ScanDirectory::new();
        let path = dir.0.join("locked.bin");
        std::fs::write(&path, empty_container(1)).unwrap();
        let _locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap();
        let state = super::scan_precompile(std::slice::from_ref(&dir.0), 1, None, false, |_| panic!("unreadable shader reached compiler")).unwrap();
        assert_eq!(state.counts.unreadable, 1);
        assert_eq!(state.counts.files, 0);
        assert_eq!(state.counts.ready(), 0);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn shader_scan_indexes_sparse_sources_and_rechecks_changed_files() {
        let dir = ScanDirectory::new();
        let game = dir.0.join("files");
        let index = dir.0.join("index");
        std::fs::create_dir(&game).unwrap();
        std::fs::create_dir(&index).unwrap();
        let carrier = game.join("carrier.bin");
        let make_carrier = |id| [vec![0; 1 << 20], empty_container(id), vec![0; 1 << 20]].concat();
        std::fs::write(&carrier, make_carrier(1)).unwrap();
        std::fs::write(game.join("empty.bin"), vec![0; 1 << 18]).unwrap();
        let found = std::sync::Mutex::new(Vec::new());
        let scan = |full_scan| {
            found.lock().unwrap().clear();
            let state = super::scan_precompile(std::slice::from_ref(&game), 8, Some(&index), full_scan, |bytes| {
                found.lock().unwrap().push(bytes[4]);
                Ok(false)
            }).unwrap();
            let mut seen = found.lock().unwrap().clone();
            seen.sort_unstable();
            (state.counts, seen)
        };
        let (initial, shaders) = scan(false);
        assert_eq!(shaders, [1]);
        assert_eq!(initial.indexed, 0);
        let (repeat, shaders) = scan(false);
        // Precompile still checks the actual translation cache for this shader.
        assert_eq!(shaders, [1]);
        assert_eq!(repeat.indexed, 2);
        assert_eq!(repeat.bytes_read, 32);
        assert!(initial.bytes_read > repeat.bytes_read);

        let modified = std::fs::metadata(&carrier).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(&carrier, make_carrier(2)).unwrap();
        std::fs::File::options().write(true).open(&carrier).unwrap().set_modified(modified).unwrap();
        std::fs::write(game.join("new.bin"), empty_container(3)).unwrap();
        let (changed, shaders) = scan(false);
        assert_eq!(shaders, [2, 3]);
        assert_eq!(changed.indexed, 1);
        let (forced, shaders) = scan(true);
        assert_eq!(forced.indexed, 0);
        assert_eq!(shaders, [2, 3]);
        for file in std::fs::read_dir(&index).unwrap() {
            std::fs::write(file.unwrap().path(), b"incomplete index").unwrap();
        }
        let (recovered, shaders) = scan(false);
        assert_eq!(recovered.indexed, 0);
        assert_eq!(shaders, [2, 3]);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn shader_scan_index_retains_packed_and_raw_sources_far_apart() {
        let dir = ScanDirectory::new();
        let index = dir.0.join("index");
        std::fs::create_dir(&index).unwrap();
        let file = dir.0.join("archive.bin");
        let container = empty_container(2);
        // A final, uncompressed DEFLATE block inside an SGD5 record.
        let size = container.len() as u16;
        let mut deflate = vec![1];
        deflate.extend_from_slice(&size.to_le_bytes());
        deflate.extend_from_slice(&(!size).to_le_bytes());
        deflate.extend_from_slice(&container);
        let packed_len = deflate.len() as u32 + 12;
        let mut data = b"SGD5".to_vec();
        data.resize(1 << 18, 0);
        data.extend_from_slice(&empty_container(1));
        data.resize(1 << 19, 0);
        data.extend_from_slice(&[0, 0x3c]);
        for word in [packed_len, 0x000D_DCE7, packed_len, u32::from(size)] {
            data.extend_from_slice(&word.to_le_bytes());
        }
        data.extend(deflate);
        std::fs::write(&file, &data).unwrap();
        for expected_indexed in [0, 1] {
            let state = super::scan_precompile(std::slice::from_ref(&file), 4, Some(&index), false, |bytes| {
                Ok(bytes[4] == 1)
            }).unwrap();
            assert_eq!((state.counts.indexed, state.counts.cached, state.counts.translated), (expected_indexed, 1, 1));
            assert_eq!(state.counts.corrupt, 0);
            if expected_indexed != 0 {
                assert!(state.counts.bytes_read < 256);
            }
        }
    }

    /// Shader dumps are game-derived, so a dump directory in the repo is refused.
    #[test]
    fn emit_dump_inside_repo_is_refused() {
        // SAFETY: no other test in this binary touches the environment.
        unsafe { std::env::set_var("VICTORY_EMIT_DUMP", env!("CARGO_MANIFEST_DIR")) };
        let missing = std::env::temp_dir().join("victory-translate-no-such-dir");
        let err = super::run(vec![missing], false, false, false, Some(1)).unwrap_err();
        // SAFETY: as above; unset so a later test's `run` is not refused.
        unsafe { std::env::remove_var("VICTORY_EMIT_DUMP") };
        assert!(
            matches!(
                err.downcast_ref(),
                Some(victory_core::PolicyError::InsideRepo { .. })
            ),
            "{err}"
        );
    }
}

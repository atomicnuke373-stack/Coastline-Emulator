//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
// Reuse a validated catalogue and compiler for three consecutive batches.
const REUSE_BATCHES: usize = 3;
const REUSE_PROCESSES: usize = 2;
const REUSE_WORKER: &str = "COASTLINE_WARM_REUSE_WORKER";
const HOST_LIBRARY_LIMIT: usize = 32;
const HOST_LIBRARY_JOBS: usize = 2;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);
const LAUNCH_STALL: Duration = Duration::from_secs(30);
const WATCHDOG_CHECK: Duration = Duration::from_millis(500);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// Successful work and compiler failures both belong to one compatible
/// translator, driver, sampler order, program path and adapter. An older
/// failure must not hide a pipeline a newer translator can now prepare.
fn fingerprint() -> (String, String, String) {
    let program = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let card = victory_shader::emit::host::hardware_adapter().map(|(_, name, _)| name).unwrap_or_default();
    let mut h = blake3::Hasher::new();
    let compatibility = known::fingerprint();
    h.update(compatibility.as_bytes());
    h.update(program.as_bytes());
    h.update(card.as_bytes());
    (h.finalize().to_hex()[..16].to_owned(), card, compatibility)
}

/// Both record files start with `fingerprint key`; a failure has its reason
/// after that. Legacy unversioned failures deliberately do not match.
fn recorded<'a>(text: &'a str, fingerprint: &str) -> HashSet<&'a str> {
    text.lines().filter_map(|line| {
        let mut words = line.split_ascii_whitespace();
        if words.next()? != fingerprint {
            return None;
        }
        let key = words.next()?;
        is_hex(key, 32).then_some(key)
    }).collect()
}

const REFUSALS_MAX_BYTES: u64 = 16 << 20;
const REFUSAL_PROBE: &str = "COASTLINE_WARM_REFUSAL_PROBE";

fn refusal_file(dir: &Path, program: &Path, context: &str) -> std::io::Result<PathBuf> {
    let mut digest = blake3::Hasher::new();
    digest.update(b"Coastline translator refusals v1\0");
    digest.update(context.as_bytes());
    digest.update_reader(std::fs::File::open(program)?)?;
    Ok(dir.join(format!("warm-refusals-v1-{}.txt", digest.finalize().to_hex())))
}

fn read_refusals(path: &Path) -> String {
    let Ok(file) = std::fs::File::open(path) else { return String::new() };
    let mut text = String::new();
    if file.take(REFUSALS_MAX_BYTES + 1).read_to_string(&mut text).is_ok_and(|n| n as u64 <= REFUSALS_MAX_BYTES) {
        text
    } else {
        String::new()
    }
}

fn stable_refusals(text: &str) -> HashSet<&str> {
    let mut keys = HashSet::new();
    for line in text.split_inclusive('\n').filter_map(|line| line.strip_suffix('\n')) {
        let Some((key, state)) = line.split_once(' ') else { continue };
        if !is_hex(key, 32) { continue; }
        match state {
            "unsupported-v1" => { keys.insert(key); }
            "retry-v1" => { keys.remove(key); }
            _ => {}
        }
    }
    keys
}

fn is_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|b| b.is_ascii_hexdigit())
}

// The bounded hint written by the runtime. It never grants eligibility.
const FIRST_USE_FILE: &str = "early-pipeline-order.txt";
const FIRST_USE_FORMAT: &str = "COASTLINE_PIPELINE_ORDER_V1";
const FIRST_USE_MAX: usize = 8192;
const FIRST_USE_BYTES: u64 = (FIRST_USE_MAX * 34 + 128) as u64;
const STALL_HINT_BYTES: u64 = (known::STALL_HINT_MAX * 80 + 128) as u64;
const STALL_COST_BYTES: u64 = (known::STALL_HINT_MAX * 48 + 256) as u64;

#[derive(Default)]
struct EarlyPipelines<'a> {
    keys: HashSet<&'a str>,
    rank: HashMap<&'a str, usize>,
    previous_rank: HashMap<&'a str, usize>,
    stalls: HashMap<&'a str, (Reverse<u32>, Reverse<u32>, u64)>,
    compile_ms: HashMap<&'a str, u32>,
    median_compile_ms: Option<u32>,
}

impl<'a> EarlyPipelines<'a> {
    fn read(early: &'a str, order: &'a str, compatibility: &str) -> Self {
        let keys: HashSet<_> = early.lines().collect();
        let mut rank = HashMap::new();
        let mut previous_rank = HashMap::new();
        let mut lines = order.lines();
        let header = lines.next().and_then(|header| header.split_once(' '));
        let first_use = match header {
            Some((FIRST_USE_FORMAT, actual)) if actual == compatibility => Some(&mut rank),
            Some((FIRST_USE_FORMAT, actual)) if is_hex(actual, 16) => Some(&mut previous_rank),
            _ => None,
        };
        if let Some(first_use) = first_use {
            for (position, key) in lines.take(FIRST_USE_MAX).enumerate() {
                if is_hex(key, 32) && keys.contains(key) {
                    first_use.entry(key).or_insert(position);
                }
            }
        }
        Self { keys, rank, previous_rank, ..Self::default() }
    }

    fn with_stalls(mut self, stalls: &'a str, compatibility: Option<&str>) -> Self {
        let Some(compatibility) = compatibility else { return self };
        let mut lines = stalls.lines();
        let legacy = match lines.next().and_then(|header| header.split_once(' ')) {
            Some((known::STALL_HINT_FORMAT, actual)) if actual == compatibility => false,
            Some((known::STALL_HINT_LEGACY_FORMAT, actual)) if actual == compatibility => true,
            _ => return self,
        };
        for line in lines.take(known::STALL_HINT_MAX) {
            let mut fields = line.split_ascii_whitespace();
            let Some(key) = fields.next() else { continue };
            let frames = if legacy { Some(1) } else { fields.next().and_then(|s| s.parse::<u32>().ok()) };
            let (Some(frames), Some(ms), Some(order), None) =
                (frames, fields.next(), fields.next(), fields.next()) else { continue };
            if is_hex(key, 32) && self.keys.contains(key)
                && frames != 0
                && let (Ok(ms), Ok(order)) = (ms.parse::<u32>(), order.parse::<u64>())
                && (known::STALL_HINT_MIN_MS..=known::STALL_HINT_MAX_MS).contains(&ms)
            {
                self.stalls.entry(key).or_insert((Reverse(frames), Reverse(ms), order));
            }
        }
        self
    }

    fn with_compile_costs(mut self, costs: &str, stalls: &str, compatibility: Option<&str>) -> Self {
        let Some(compatibility) = compatibility else { return self };
        if costs.is_empty() || self.stalls.is_empty() {
            return self;
        }
        let mut lines = costs.lines();
        let source = blake3::hash(stalls.as_bytes());
        let header = format!("{} {compatibility} {}", known::STALL_COST_FORMAT, source.to_hex());
        if lines.next() != Some(header.as_str()) {
            return self;
        }
        for line in lines.take(known::STALL_HINT_MAX) {
            let mut fields = line.split_ascii_whitespace();
            let (Some(key), Some(ms), None) = (fields.next(), fields.next(), fields.next()) else { continue };
            if let Some((&stall_key, _)) = self.stalls.get_key_value(key)
                && let Ok(ms) = ms.parse::<u32>()
                && (1..=known::STALL_COST_MAX_MS).contains(&ms)
            {
                self.compile_ms.entry(stall_key).or_insert(ms);
            }
        }
        let mut durations: Vec<_> = self.compile_ms.values().copied().collect();
        durations.sort_unstable();
        self.median_compile_ms = durations.get(durations.len() / 2)
            .map(|&upper| (upper + durations[(durations.len() - 1) / 2]) / 2);
        self
    }

    fn prioritize(&self, keys: &[String], indices: &mut [usize], estimated: bool) {
        indices.sort_by_cached_key(|&n| {
            let key = keys[n].as_str();
            let stall = self.stalls.get(key).copied().unwrap_or((Reverse(0), Reverse(0), u64::MAX));
            let score = if estimated {
                let ms = self.compile_ms.get(key).copied().or(self.median_compile_ms).unwrap_or(1);
                let Reverse(frames) = stall.0;
                // Frames per second of build time, scaled to keep ties rare.
                u64::from(frames) * 1_000_000 / u64::from(ms)
            } else {
                0
            };
            (
                !self.keys.contains(key),
                Reverse(score),
                stall,
                self.rank.get(key).copied().unwrap_or(usize::MAX),
                key,
            )
        });
    }
}

fn read_first_use(dir: &Path) -> String {
    read_hint(dir, FIRST_USE_FILE, FIRST_USE_BYTES)
}

fn read_stall_priority(dir: &Path) -> String {
    if known::stall_priority_enabled() {
        read_hint(dir, known::STALL_HINT_FILE, STALL_HINT_BYTES)
    } else {
        String::new()
    }
}

fn read_hint(dir: &Path, name: &str, bytes: u64) -> String {
    let Ok(file) = std::fs::File::open(dir.join(name)) else { return String::new() };
    let mut text = String::new();
    if file.take(bytes + 1).read_to_string(&mut text).is_ok_and(|n| n as u64 <= bytes) {
        text
    } else {
        String::new()
    }
}

fn selected(
    keys: &[String], completed: &HashSet<&str>, bad: &HashSet<&str>, early: &EarlyPipelines<'_>,
    again: bool, used: bool, limit: Option<usize>,
) -> Vec<usize> {
    let mut all: Vec<usize> = (0..keys.len()).filter(|&n| {
        let key = keys[n].as_str();
        (again || !completed.contains(key)) && !bad.contains(key) && (!used || early.keys.contains(key))
    }).collect();
    let estimated = early.median_compile_ms.is_some()
        && all.iter().any(|&n| early.compile_ms.contains_key(keys[n].as_str()));
    if !estimated && let Some(limit) = limit.filter(|&limit| limit < all.len()) {
        // Preserve the old membership and selection when no compatible
        // estimate applies to any of these candidates.
        all.sort_by_cached_key(|&n| (!early.keys.contains(keys[n].as_str()), &keys[n]));
        all.truncate(limit);
        if early.rank.is_empty() && early.stalls.is_empty() {
            return all;
        }
    }
    early.prioritize(keys, &mut all, estimated);
    if estimated && let Some(limit) = limit {
        all.truncate(limit);
    }
    all
}

/// Prefer compatible observations. After an update, the previous first-use
/// order can still tell us which exact title pipelines to prepare.
fn selected_critical(
    keys: &[String], completed: &HashSet<&str>, bad: &HashSet<&str>, early: &EarlyPipelines<'_>, limit: usize,
) -> Vec<usize> {
    let eligible = |key: &str| !completed.contains(key) && !bad.contains(key);
    let mut all: Vec<usize> = keys.iter().enumerate().filter_map(|(n, key)| {
        let key = key.as_str();
        (eligible(key) && (early.stalls.contains_key(key) || early.rank.contains_key(key))).then_some(n)
    }).collect();
    if all.is_empty() && !early.previous_rank.is_empty() {
        all.extend(keys.iter().enumerate().filter_map(|(n, key)| {
            (eligible(key) && early.previous_rank.contains_key(key.as_str())).then_some(n)
        }));
        all.sort_by_key(|&n| early.previous_rank[keys[n].as_str()]);
    } else {
        early.prioritize(keys, &mut all, early.median_compile_ms.is_some());
    }
    all.truncate(limit);
    all
}

fn pipeline_batches(pipelines: &[usize], workers: usize) -> Vec<&[usize]> {
    pipeline_lifetimes(pipelines, workers, 1)
}

fn pipeline_lifetimes(pipelines: &[usize], workers: usize, batches_per_process: usize) -> Vec<&[usize]> {
    let count = pipelines.len().div_ceil(AT_ONCE * batches_per_process).max(workers.min(pipelines.len()));
    if count == 0 {
        return Vec::new();
    }
    let (width, extra) = (pipelines.len() / count, pipelines.len() % count);
    let mut offset = 0;
    (0..count).map(|index| {
        let end = offset + width + usize::from(index < extra);
        let batch = &pipelines[offset..end];
        offset = end;
        batch
    }).collect()
}

/// The OS removes the index when the last handle closes, even if the
/// launcher cancels the preparation tree.
fn worker_index(dir: &Path, catalogue: &known::PreparationCatalogue) -> Result<tempfile::NamedTempFile> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

    let mut file = tempfile::Builder::new().prefix(".warm-index-").make_in(dir, |path| {
        std::fs::File::options()
            .read(true).write(true).create_new(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(path)
    })?;
    let shaders = catalogue.write_worker_index(dir, std::io::BufWriter::new(file.as_file_mut()))?;
    println!("shader catalogue: worker index ready, {shaders} shader locations");
    Ok(file)
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, launch_preparation: bool, host_library: bool, critical: bool) -> Result<()> {
    if host_library {
        check_host_library_options(jobs, limit, used, launch_preparation)?;
    }
    let dir = folder()?;
    // Every replacement compiler uses this run's original executable and
    // working directory. Do not depend on process-global cwd at each spawn.
    let launch = WorkerLaunch::capture()?;
    let began = Instant::now();
    // (A first preload on a PC no run has written pipelines down on yet: none known.)
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    if host_library {
        known::use_library(dir.with_file_name("shaders"));
    } else {
        known::use_translations(dir.with_file_name("shaders"));
    }
    // The driver keeps what is made here by program path and card: made by
    // another copy of this program, or on the other card of a PC with two, a
    // pipeline is not made for this one (v2026.11.27.8 made them all on an RTX
    // 5060 Ti while the runs played on the RTX 5070 beside it: black parts in
    // the picture where the 5070 had not made a pipeline yet).
    let (fingerprint, card, compatibility) = fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let catalogue = known::PreparationCatalogue::open(&dir)
        .with_context(|| format!("opening pipeline catalogue {}", dir.display()))?;
    let keys = catalogue.keys();
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    // A driver warm record does not mean the profile's D3D12 library owns
    // the pipeline. In library mode let D3D12 check actual residency on disk.
    let mut completed = if host_library { HashSet::new() } else { recorded(&listed, &fingerprint) };
    let made_before = completed.len();
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad = recorded(&bad, &fingerprint);
    let context = known::refusal_context();
    let refusal_path = context.as_deref().and_then(|stamp| refusal_file(&dir, &launch.executable, stamp).ok());
    let refusals = refusal_path.as_deref().map(read_refusals).unwrap_or_default();
    let unsupported = stable_refusals(&refusals);
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let order = read_first_use(&dir);
    let stalls = read_stall_priority(&dir);
    let costs = if known::stall_cost_enabled() {
        read_hint(&dir, known::STALL_COST_FILE, STALL_COST_BYTES)
    } else {
        String::new()
    };
    let early = EarlyPipelines::read(&early, &order, &compatibility)
        .with_stalls(&stalls, context.as_deref()).with_compile_costs(&costs, &stalls, context.as_deref());
    completed.extend(unsupported.iter().copied());
    let all = if critical {
        selected_critical(&keys, &completed, &bad, &early, limit.unwrap_or(0))
    } else {
        selected(&keys, &completed, &bad, &early, again, used, limit)
    };
    if host_library {
        return bounded_host_library(&dir, &keys, &all, jobs.unwrap_or(1), critical);
    }
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    let requested_reuse = !launch_preparation && std::env::var_os("VICTORY_WARM_PERSISTENT").is_some_and(|v| v == "1");
    let index_file = if all.is_empty() || std::env::var_os("VICTORY_WARM_CATALOGUE_INDEX").is_some_and(|v| v == "0") {
        None
    } else {
        match worker_index(&dir, &catalogue) {
            Ok(file) => Some(file),
            Err(error) => {
                eprintln!("shader catalogue index unavailable; reading the original catalogue: {error}");
                None
            }
        }
    };
    drop(catalogue);
    let index_path = index_file.as_ref().map(|file| file.path());
    let reuse = requested_reuse && index_path.is_some();
    let jobs = if reuse { jobs.min(REUSE_PROCESSES) } else { jobs };
    let chunks = if reuse { pipeline_lifetimes(&all, jobs, REUSE_BATCHES) } else { pipeline_batches(&all, jobs) };
    let workers = jobs.min(chunks.len());
    println!(
        "{} pipelines known, {made_before} made before ({fingerprint}, on {card}), {} bad; {} to make, {workers} processes",
        keys.len(),
        bad.len(),
        all.len()
    );
    println!("shader refusals: {} compatible unsupported entries{}", unsupported.len(), if again { " (retry requested)" } else { "" });
    if !early.stalls.is_empty() {
        let prioritized = all.iter().filter(|&&n| early.stalls.contains_key(keys[n].as_str())).count();
        println!("pipeline stall priority: {prioritized} previously blocked pipelines among {} selected", all.len());
    }
    if known::stall_cost_enabled() {
        let measured = all.iter().filter(|&&n| early.compile_ms.contains_key(keys[n].as_str())).count();
        if let Some(fallback_ms) = early.median_compile_ms {
            println!("pipeline compile-cost priority: {measured} selected with compatible measurements; {fallback_ms} ms estimate for unmeasured jobs");
        } else {
            println!("pipeline compile-cost priority: no compatible measurements, using existing priorities");
        }
    }
    println!("shader worker launch: executable={:?}; working_directory={:?}; pipeline_cache={:?}",
        launch.executable, launch.working_directory, dir);
    if reuse {
        println!("persistent shader warming: at most {REUSE_BATCHES} batches per process, {workers} processes");
    }
    let next = AtomicUsize::new(0);
    let worker_slots = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let stopped = AtomicBool::new(false);
    let deferred = AtomicUsize::new(0);
    let failed = Mutex::new(None);
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    let refusal_out = Mutex::new(refusal_path.and_then(|path| {
        std::fs::OpenOptions::new().create(true).append(true).open(path)
            .inspect_err(|error| eprintln!("could not open shader refusal records: {error}")).ok()
    }));
    let unsupported_count = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let worker = worker_slots.fetch_add(1, Ordering::Relaxed) + 1;
                let work = || -> Result<()> {
                    while !stopped.load(Ordering::Relaxed) {
                        let batch = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&chunk) = chunks.get(batch) else { break };
                        let mut rest = chunk;
                        while !rest.is_empty() && !stopped.load(Ordering::Relaxed) {
                            let tail = || launch_preparation && next.load(Ordering::Relaxed) >= chunks.len();
                            let observed = |n: usize, ms: f64, result: WorkerResult| {
                                let there = result == WorkerResult::Prepared;
                                let key = keys[n].as_str();
                                let record = result.refusal_record(context.as_deref(), unsupported.contains(key));
                                if let Some(record) = record.filter(|_| is_hex(key, 32)) {
                                    let mut output = lock(&refusal_out);
                                    let line = format!("\n{key} {record}\n");
                                    if let Some(file) = output.as_mut()
                                        && let Err(error) = file.write_all(line.as_bytes())
                                    {
                                        eprintln!("could not record a shader refusal: {error}");
                                        *output = None;
                                    }
                                }
                                if ms >= SLOW_MS {
                                    writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]).context("recording a slow pipeline")?;
                                }
                                let mut state = lock(&state);
                                state.0.push(ms);
                                state.1 += usize::from(!there);
                                if matches!(result, WorkerResult::Unsupported(_)) {
                                    unsupported_count.fetch_add(1, Ordering::Relaxed);
                                }
                                let count = state.0.len() + state.2;
                                if count.is_multiple_of(100) || count == all.len() {
                                    println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
                                }
                                drop(state);
                                // One with no host pipeline was left out (a
                                // pipeline the run's switches leave out, such as
                                // `CS_RaytracingResolve` without the structure
                                // builder) or refused: not done, so that a warm
                                // with other switches still makes it.
                                if there {
                                    writeln!(lock(&done_out), "{fingerprint} {}", keys[n]).context("recording a prepared pipeline")?;
                                }
                                Ok(())
                            };
                            let run_child = || {
                                if stopped.load(Ordering::Relaxed) {
                                    return Ok(None);
                                }
                                child(&launch, worker, batch + 1, rest, index_path, tail, context.is_some(), reuse, observed).map(Some)
                            };
                            let outcome = if reuse { known::with_warm_worker(run_child) } else { run_child() }?;
                            let Some(outcome) = outcome else { break };
                            rest = &rest[outcome.completed..];
                            if outcome.deferred {
                                let n = rest[0];
                                println!("pipeline {n} {}: deferred after {} s without progress", keys[n], LAUNCH_STALL.as_secs());
                                deferred.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            match (outcome.crashed, rest.split_first()) {
                                (Some(why), Some((&n, after))) => {
                                    // The one it was at.
                                    println!("pipeline {n} {}: {why}", keys[n]);
                                    writeln!(lock(&bad_out), "{fingerprint} {} {why}", keys[n]).context("recording a failed pipeline")?;
                                    let mut state = lock(&state);
                                    state.2 += 1;
                                    let count = state.0.len() + state.2;
                                    if count.is_multiple_of(100) || count == all.len() {
                                        println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
                                    }
                                    rest = after;
                                }
                                (None, Some(_)) if reuse => {
                                    println!("shader compiler worker {worker}: recycled after {} pipelines; keeping completed work", outcome.completed);
                                    continue;
                                }
                                _ => break,
                            }
                        }
                    }
                    Ok(())
                };
                if let Err(error) = work() {
                    stopped.store(true, Ordering::Relaxed);
                    let mut failed = lock(&failed);
                    if failed.is_none() {
                        *failed = Some(error);
                    }
                }
            });
        }
    });
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} prepared, {refused} refused, {crashed} crashed; {} of {} processed in {:.0} s; ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len() - refused,
        times.len() + crashed,
        all.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    let unsupported_count = unsupported_count.into_inner();
    println!("shader refusals: {unsupported_count} typed unsupported, {} other refusals remain eligible for retry",
        refused - unsupported_count);
    let deferred = deferred.into_inner();
    if deferred != 0 {
        println!("launch preparation: {deferred} stalled pipelines deferred");
    }
    if let Some(error) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(error.context("shader preparation incomplete; completed work has been kept"));
    }
    Ok(())
}

fn check_host_library_options(jobs: Option<usize>, limit: Option<usize>, used: bool, launch_preparation: bool) -> Result<()> {
    anyhow::ensure!(used && !launch_preparation, "--host-library requires --used and a separate, offline warm command");
    anyhow::ensure!(
        limit.is_some_and(|count| (1..=HOST_LIBRARY_LIMIT).contains(&count)),
        "--host-library requires an explicit --limit from 1 to {HOST_LIBRARY_LIMIT}"
    );
    anyhow::ensure!(jobs.is_none_or(|count| (1..=HOST_LIBRARY_JOBS).contains(&count)),
        "--host-library supports 1 to {HOST_LIBRARY_JOBS} jobs");
    Ok(())
}

fn bounded_host_library(dir: &Path, keys: &[String], all: &[usize], jobs: usize, critical: bool) -> Result<()> {
    let jobs = jobs.min(all.len());
    println!("host pipeline library preparation: {} selected, {jobs} jobs", all.len());
    if all.is_empty() {
        return Ok(());
    }
    let began = Instant::now();
    let (confirmed, driver_only, unconfirmed) =
        (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let checkpoint = critical && jobs == 1;
    let (checkpoint_bytes, checkpoint_stores) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|scope| {
        for t in 0..jobs {
            let work: Vec<_> = all.iter().copied().skip(t).step_by(jobs).collect();
            let (confirmed, driver_only, unconfirmed) = (&confirmed, &driver_only, &unconfirmed);
            let (checkpoint_bytes, checkpoint_stores) = (&checkpoint_bytes, &checkpoint_stores);
            scope.spawn(move || known::with_warm_worker(|| {
                known::make_with_library_status(dir, &work, |index, result| {
                    if let Some((ms, result, library)) = result {
                        if result == known::Preparation::Prepared {
                            let count = match library {
                                known::LibraryPreparation::Confirmed => confirmed,
                                known::LibraryPreparation::DriverOnlyStaticSamplers => driver_only,
                                known::LibraryPreparation::Unconfirmed => unconfirmed,
                            };
                            count.fetch_add(1, Ordering::Relaxed);
                        }
                        println!("host pipeline library key {} {result:?} in {ms:.1} ms ({library:?})", keys[index]);
                        if checkpoint_critical_pipeline(checkpoint, work.last() != Some(&index), result, library) {
                            // The launcher can end a critical pass during its
                            // next driver call. Save this serial build now.
                            match known::keep_prepared_library() {
                                Ok((bytes, stored, _)) => {
                                    checkpoint_bytes.fetch_add(bytes, Ordering::Relaxed);
                                    checkpoint_stores.fetch_add(stored, Ordering::Relaxed);
                                    if stored != 0 {
                                        println!("host pipeline library checkpoint: {stored} stored, {bytes} bytes written");
                                    }
                                }
                                Err(error) => eprintln!("host pipeline library checkpoint will retry at the next save: {error}"),
                            }
                        }
                    }
                });
            }));
        }
    });
    let (bytes, stored, loaded) = known::keep_prepared_library().context("committing the prepared host pipeline library")?;
    let bytes = bytes + checkpoint_bytes.into_inner();
    let stored = stored + checkpoint_stores.into_inner();
    let confirmed = confirmed.into_inner();
    let driver_only = driver_only.into_inner();
    let unconfirmed = unconfirmed.into_inner();
    let made = confirmed + driver_only + unconfirmed;
    println!("host pipeline library: {made}/{} prepared, {stored} stored, {loaded} loaded, {bytes} bytes written in {:.2} s",
        all.len(), began.elapsed().as_secs_f64());
    check_host_library_results(all.len(), confirmed, driver_only, unconfirmed, stored, loaded)?;
    println!("host pipeline library ready: {confirmed} confirmed, {driver_only} driver-only");
    Ok(())
}

fn checkpoint_critical_pipeline(
    checkpoint: bool, more: bool, result: known::Preparation, library: known::LibraryPreparation,
) -> bool {
    checkpoint && more && result == known::Preparation::Prepared && library == known::LibraryPreparation::Confirmed
}

fn check_host_library_results(
    selected: usize, confirmed: usize, driver_only: usize, unconfirmed: usize, stored: u64, loaded: u64,
) -> Result<()> {
    anyhow::ensure!(confirmed + driver_only + unconfirmed == selected,
        "some selected pipelines could not be prepared");
    anyhow::ensure!(unconfirmed == 0 && stored + loaded >= confirmed as u64,
        "some prepared pipelines have no confirmed library entry ({confirmed} confirmed, {unconfirmed} unconfirmed, {driver_only} driver-only; {stored} stored, {loaded} loaded)");
    Ok(())
}

/// `victory preload`'s last step: the pipelines a run makes while it loads
/// (the early list) and those that take a second or more, made again in this
/// process and stored in the host pipeline library the runs load at their
/// start. `run` made them in processes of their own first, so the driver has
/// them and they come quickly; those that ended a process are left out. Not
/// all the known ones: one process holding the compiler's memory for 88,000
/// pipelines is what `AT_ONCE` keeps `run` from.
pub fn into_library(jobs: Option<usize>) -> Result<()> {
    let dir = folder()?;
    let cfg = victory_core::Config::load()?;
    known::use_library(cfg.cache_subdir("shaders")?);
    let (fingerprint, _, compatibility) = fingerprint();
    let keys = known::keys(&dir);
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    let (bad, early, slow) = (read("warm-bad.txt"), read("early-pipelines.txt"), read("slow-pipelines.txt"));
    let bad = recorded(&bad, &fingerprint);
    let context = known::refusal_context();
    let refusals = context.as_deref()
        .and_then(|stamp| refusal_file(&dir, &std::env::current_exe().ok()?, stamp).ok())
        .as_deref().map(read_refusals).unwrap_or_default();
    let unsupported = stable_refusals(&refusals);
    let order = read_first_use(&dir);
    let stalls = read_stall_priority(&dir);
    let early = EarlyPipelines::read(&early, &order, &compatibility).with_stalls(&stalls, context.as_deref());
    let slow: HashSet<&str> = slow.lines().filter_map(|l| l.split(' ').next()).filter(|k| !k.is_empty()).collect();
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && !unsupported.contains(key) && (early.keys.contains(key) || slow.contains(key))
        })
        .collect();
    early.prioritize(&keys, &mut all, false);
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) * 2 / 3).max(1);
    println!("into the pipeline library: {} pipelines (loading and slow ones), {threads} threads", all.len());
    let began = Instant::now();
    let (count, made) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for t in 0..threads {
            let these: Vec<usize> = all.iter().copied().skip(t).step_by(threads).collect();
            let (count, made, total, dir) = (&count, &made, all.len(), &dir);
            s.spawn(move || {
                known::make(dir, &these, |_, came| {
                    let Some((_, result)) = came else { return };
                    made.fetch_add(usize::from(result == known::Preparation::Prepared), Ordering::Relaxed);
                    let n = count.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(500) {
                        println!("{n} of {total} in the library, {:.0} s", began.elapsed().as_secs_f64());
                    }
                });
            });
        }
    });
    known::keep_library();
    println!(
        "{} of {} in the pipeline library in {:.0} s",
        made.load(Ordering::Relaxed),
        all.len(),
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, PartialEq)]
enum WorkerResult {
    Prepared,
    Retry,
    Unsupported(Option<String>),
}

impl WorkerResult {
    fn refusal_record(&self, context: Option<&str>, previous: bool) -> Option<&'static str> {
        match self {
            Self::Unsupported(Some(actual)) if context == Some(actual.as_str()) && !previous => Some("unsupported-v1"),
            Self::Prepared | Self::Retry if previous => Some("retry-v1"),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq)]
enum ChildEvent {
    Started,
    Completed { n: usize, ms: f64, result: WorkerResult },
    Recycling,
}

#[derive(Debug, PartialEq)]
struct ChildOutcome {
    completed: usize,
    crashed: Option<String>,
    deferred: bool,
}

/// Only a validated `at n` can identify a shader-specific crash. A process
/// that never started work, or omitted/out-of-order completion records,
/// indicates a preparation failure rather than a successfully drained batch.
struct ChildProgress<'a> {
    expected: &'a [usize],
    completed: usize,
    active: Option<usize>,
    reuse: bool,
    recycling: bool,
}

impl<'a> ChildProgress<'a> {
    fn new(expected: &'a [usize]) -> Self {
        Self { expected, completed: 0, active: None, reuse: false, recycling: false }
    }

    fn line(&mut self, line: &str) -> Result<Option<ChildEvent>> {
        let mut words = line.split_ascii_whitespace();
        let Some(kind @ ("at" | "made" | "recycle")) = words.next() else {
            // The executable may also print runtime-selection diagnostics.
            return Ok(None);
        };
        anyhow::ensure!(!self.recycling, "compiler worker reported more work after recycling");
        if kind == "recycle" {
            let count = words.next().and_then(|value| value.parse::<usize>().ok());
            anyhow::ensure!(self.reuse && self.active.is_none() && count == Some(self.completed)
                && self.completed >= AT_ONCE && self.completed.is_multiple_of(AT_ONCE)
                && self.completed < self.expected.len() && words.next().is_none(),
                "compiler worker reported an invalid recycle boundary");
            self.recycling = true;
            return Ok(Some(ChildEvent::Recycling));
        }
        let n: usize = words.next().context("compiler worker omitted the pipeline index")?
            .parse().context("compiler worker reported an invalid pipeline index")?;
        anyhow::ensure!(self.expected.get(self.completed) == Some(&n),
            "compiler worker reported pipeline {n} out of order");
        if kind == "at" {
            anyhow::ensure!(self.active.is_none() && words.next().is_none(),
                "compiler worker reported an invalid start record for pipeline {n}");
            self.active = Some(n);
            return Ok(Some(ChildEvent::Started));
        }
        anyhow::ensure!(self.active == Some(n), "compiler worker completed pipeline {n} before starting it");
        let ms: f64 = words.next().context("compiler worker omitted the duration")?
            .parse().context("compiler worker reported an invalid duration")?;
        anyhow::ensure!(ms.is_finite() && ms >= 0.0, "compiler worker reported an invalid duration");
        let result = match words.next() {
            Some("0") => WorkerResult::Retry,
            Some("1") => WorkerResult::Prepared,
            Some("unsupported") => match words.next() {
                Some("-") => WorkerResult::Unsupported(None),
                Some(context) if is_hex(context, 64) => WorkerResult::Unsupported(Some(context.to_owned())),
                _ => anyhow::bail!("compiler worker reported an invalid refusal context"),
            },
            _ => anyhow::bail!("compiler worker reported an invalid pipeline result"),
        };
        anyhow::ensure!(words.next().is_none(), "compiler worker reported extra completion fields");
        self.completed += 1;
        self.active = None;
        Ok(Some(ChildEvent::Completed { n, ms, result }))
    }

    fn finish(self, success: bool, why: String) -> Result<ChildOutcome> {
        if success {
            anyhow::ensure!((self.completed == self.expected.len() || self.recycling) && self.active.is_none(),
                "compiler worker exited successfully after reporting {} of {} pipelines", self.completed, self.expected.len());
            return Ok(ChildOutcome { completed: self.completed, crashed: None, deferred: false });
        }
        anyhow::ensure!(self.active.is_some(),
            "compiler worker stopped outside a pipeline after {} of {} completions: {why}", self.completed, self.expected.len());
        Ok(ChildOutcome { completed: self.completed, crashed: Some(why), deferred: false })
    }
}

/// Stable launch identity for all compiler lifetimes in one preparation.
/// This does not make an installation safe to move or delete while running.
struct WorkerLaunch {
    executable: PathBuf,
    working_directory: PathBuf,
}

impl WorkerLaunch {
    fn capture() -> Result<Self> {
        Ok(Self {
            executable: std::env::current_exe().context("locating the compiler worker executable")?,
            working_directory: std::env::current_dir().context("locating the compiler worker working directory")?,
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.current_dir(&self.working_directory);
        command
    }
}

/// Has a process make `these`; a shader crash is contained, but process or
/// protocol failures propagate so the launcher does not start after a false
/// preparation success.
#[allow(clippy::too_many_arguments)]
fn child(launch: &WorkerLaunch, worker: usize, batch: usize, these: &[usize], index: Option<&Path>, tail: impl Fn() -> bool + Sync, probe_refusal: bool, reuse: bool, each: impl FnMut(usize, f64, WorkerResult) -> Result<()>) -> Result<ChildOutcome> {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let mut command = launch.command();
    command.args(["warm", "--these", &list.join(",")]);
    command.env(REFUSAL_PROBE, if probe_refusal { "1" } else { "0" });
    command.env(REUSE_WORKER, if reuse { "1" } else { "0" });
    if let Some(path) = index {
        command.arg("--catalogue-index").arg(path);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(IDLE_PRIORITY_CLASS);
    supervise_child(&mut command, these, each, LONGEST, LAUNCH_STALL, tail, reuse).with_context(|| format!(
        "shader compiler worker {worker}, batch {batch}, first pipeline {:?}, {} remaining in this batch",
        these.first(), these.len()))
}

fn path_status(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(metadata) => format!("exists=true, is_file={}, is_directory={}", metadata.is_file(), metadata.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "exists=false".to_owned(),
        Err(error) => format!("metadata_error={error}"),
    }
}

fn worker_start_error(command: &Command) -> String {
    let executable = Path::new(command.get_program());
    let cwd = command.get_current_dir().map(Path::to_path_buf).map(Ok).unwrap_or_else(std::env::current_dir);
    let directory = match cwd {
        Ok(path) => format!("{path:?} ({})", path_status(&path)),
        Err(error) => format!("unavailable ({error})"),
    };
    // Only the launch paths are included, never an environment dump. Keep
    // the spawn error itself in the anyhow chain, including its OS code.
    format!("starting a shader compiler worker; executable={executable:?} ({}); working_directory={directory}",
        path_status(executable))
}

#[cfg(test)]
fn child_command(command: &mut Command, these: &[usize], mut each: impl FnMut(usize, f64, WorkerResult) -> Result<()>) -> Result<ChildOutcome> {
    child_command_with_deadline(command, these, &mut each, LONGEST)
}

/// Completion closes the channel and wakes this wait immediately. The
/// periodic check still handles a worker that stops producing output or
/// closes stdout without exiting; valid pipeline records refresh `heard`.
fn watchdog_expired(
    completed: mpsc::Receiver<()>,
    check: Duration,
    deadline: impl Fn() -> Option<WorkerDeadline>,
) -> Option<WorkerDeadline> {
    loop {
        match completed.recv_timeout(check) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(reason) = deadline() {
                    return Some(reason);
                }
            }
        }
    }
}

/// This guard lives inside the thread scope, so even an unwinding callback
/// closes the completion channel before the scope joins its watchdog.
/// Reap the owned worker too: stopping the watchdog must not orphan it.
struct ChildScope<'a> {
    process: &'a Mutex<std::process::Child>,
    completion: Option<mpsc::Sender<()>>,
}

impl Drop for ChildScope<'_> {
    fn drop(&mut self) {
        drop(self.completion.take());
        let mut process = lock(self.process);
        if process.try_wait().is_ok_and(|status| status.is_some()) {
            return;
        }
        let _ = process.kill();
        let _ = process.wait();
    }
}

#[cfg(test)]
fn child_command_with_deadline(command: &mut Command, these: &[usize], each: impl FnMut(usize, f64, WorkerResult) -> Result<()>, longest: Duration) -> Result<ChildOutcome> {
    supervise_child(command, these, each, longest, LAUNCH_STALL, || false, false)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum WorkerDeadline {
    Hang,
    Defer,
}

fn supervise_child(
    command: &mut Command,
    these: &[usize],
    mut each: impl FnMut(usize, f64, WorkerResult) -> Result<()>,
    longest: Duration,
    launch_stall: Duration,
    tail: impl Fn() -> bool + Sync,
    reuse: bool,
) -> Result<ChildOutcome> {
    let mut process = command.spawn().with_context(|| worker_start_error(command))?;
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        let _ = process.wait();
        anyhow::bail!("shader compiler worker has no output pipe");
    };
    let process = Mutex::new(process);
    let activity = Mutex::new((Instant::now(), false));
    let stopped_for = Mutex::new(None);
    let mut progress = ChildProgress::new(these);
    progress.reuse = reuse;
    let (reported, status) = std::thread::scope(|s| {
        let (completion, completed) = mpsc::channel();
        let _cleanup = ChildScope { process: &process, completion: Some(completion) };
        s.spawn(|| {
            let reason = watchdog_expired(completed, WATCHDOG_CHECK, || {
                let (heard, making_last) = *lock(&activity);
                let elapsed = heard.elapsed();
                if making_last && elapsed >= launch_stall && tail() {
                    Some(WorkerDeadline::Defer)
                } else if elapsed >= longest {
                    Some(WorkerDeadline::Hang)
                } else {
                    None
                }
            });
            if let Some(reason) = reason {
                if lock(&process).kill().is_ok() {
                    *lock(&stopped_for) = Some(reason);
                }
            }
        });
        let reported = (|| -> Result<()> {
            for line in BufReader::new(out).lines() {
                let line = line.context("reading shader compiler worker output")?;
                if let Some(reason) = line.strip_prefix("shader catalogue error: ") {
                    anyhow::bail!("shader compiler could not read its catalogue: {reason}");
                }
                if let Some(event) = progress.line(&line)? {
                    let making_last = event == ChildEvent::Started && progress.completed + 1 == these.len();
                    *lock(&activity) = (Instant::now(), making_last);
                    if let ChildEvent::Completed { n, ms, result } = event {
                        each(n, ms, result)?;
                    }
                }
            }
            Ok(())
        })();
        if reported.is_err() {
            let _ = lock(&process).kill();
        }
        // Keep the watchdog alive until the process exits, even if it closes
        // stdout first. Do not hold its mutex across a blocking wait.
        let status = loop {
            let waited = lock(&process).try_wait();
            match waited {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    let _ = lock(&process).kill();
                    let _ = lock(&process).wait();
                    break Err(error);
                }
            }
        };
        (reported, status)
    });
    reported?;
    let status = status.context("waiting for the shader compiler worker")?;
    let stopped_for = stopped_for.into_inner().unwrap_or_else(|e| e.into_inner());
    // A completion can already be buffered when the watchdog kills a
    // worker. Preserve that result if it arrived before termination.
    if !status.success() && stopped_for == Some(WorkerDeadline::Defer)
        && progress.completed + 1 == these.len() && progress.active.is_some()
    {
        return Ok(ChildOutcome { completed: progress.completed, crashed: None, deferred: true });
    }
    if stopped_for == Some(WorkerDeadline::Defer) && progress.completed == these.len() {
        return progress.finish(true, String::new());
    }
    let why = if stopped_for == Some(WorkerDeadline::Hang) {
        format!("hung for {} s", longest.as_secs_f64())
    } else {
        format!("{status}")
    };
    progress.finish(status.success(), why)
}

fn reused_batches(
    these: &[usize], mut make: impl FnMut(&[usize]) -> std::io::Result<()>, mut keep: impl FnMut() -> bool,
) -> std::io::Result<usize> {
    let mut completed = 0;
    for batch in these.chunks(AT_ONCE) {
        make(batch)?;
        completed += batch.len();
        if completed < these.len() && !keep() {
            break;
        }
    }
    Ok(completed)
}

/// What such a process does.
pub fn worker(these: &str, index: Option<&Path>) -> Result<()> {
    let dir = folder()?;
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let probe = std::env::var_os(REFUSAL_PROBE).is_some_and(|value| value == "1");
    let reuse = std::env::var_os(REUSE_WORKER).is_some_and(|value| value == "1");
    anyhow::ensure!(!reuse || (index.is_some() && these.len() <= AT_ONCE * REUSE_BATCHES),
        "invalid assignment for a persistent shader worker");
    let mut out = std::io::stdout();
    let mut report = |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, known::Preparation::Prepared)) => writeln!(out, "made {n} {ms:.2} 1"),
            Some((ms, known::Preparation::Retry)) => writeln!(out, "made {n} {ms:.2} 0"),
            Some((ms, known::Preparation::UnsupportedShader)) => {
                let context = probe.then(known::refusal_context).flatten();
                writeln!(out, "made {n} {ms:.2} unsupported {}", context.as_deref().unwrap_or("-"))
            }
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    };
    if let Some(index) = index {
        let completed = if reuse {
            known::WorkerCatalogue::open(&dir, index).and_then(|mut catalogue| {
                reused_batches(&these, |batch| catalogue.make(batch, &mut report), known::keep_warm_worker)
            })
        } else {
            known::make_indexed(&dir, index, &these, &mut report).map(|()| these.len())
        };
        match completed {
            Ok(count) if count < these.len() => {
                writeln!(out, "recycle {count}").and_then(|()| out.flush())?;
            }
            Ok(_) => {}
            Err(error) => {
                let _ = writeln!(out, "shader catalogue error: {error}").and_then(|()| out.flush());
                return Err(error.into());
            }
        }
    } else {
        known::make(&dir, &these, &mut report);
    }
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "0123456789abcdef";
    const CURRENT: &str = "fedcba9876543210";
    const FIRST: &str = "11111111111111111111111111111111";
    const SECOND: &str = "22222222222222222222222222222222";
    const THIRD: &str = "33333333333333333333333333333333";
    const FOURTH: &str = "44444444444444444444444444444444";

    #[test]
    fn persistent_warm_keeps_order_and_checks_memory_at_batch_boundaries() {
        let keys: Vec<usize> = (0..503).collect();
        let assignments = pipeline_lifetimes(&keys, REUSE_PROCESSES, REUSE_BATCHES);
        assert!(assignments.iter().all(|batch| !batch.is_empty() && batch.len() <= AT_ONCE * REUSE_BATCHES));
        assert_eq!(assignments.concat(), keys);
        let mut seen = Vec::new();
        let mut checks = 0;
        let completed = reused_batches(&keys[..2 * AT_ONCE + 1], |batch| {
            seen.extend_from_slice(batch);
            Ok(())
        }, || { checks += 1; checks == 1 }).unwrap();
        assert_eq!(completed, 2 * AT_ONCE);
        assert_eq!(seen, keys[..completed]);
        assert_eq!(checks, 2);
        let completed = reused_batches(&keys[..2 * AT_ONCE + 1], |_| Ok(()), || true).unwrap();
        assert_eq!(completed, 2 * AT_ONCE + 1);
    }

    #[test]
    fn persistent_warm_recycle_requires_an_observed_batch_boundary_and_clean_exit() {
        let these: Vec<usize> = (0..=AT_ONCE).collect();
        let marker = format!("recycle {AT_ONCE}");
        let first_batch = |reuse| {
            let mut progress = ChildProgress::new(&these);
            progress.reuse = reuse;
            for &key in &these[..AT_ONCE] {
                progress.line(&format!("at {key}")).unwrap();
                progress.line(&format!("made {key} 1 0")).unwrap();
            }
            progress
        };
        assert!(first_batch(false).line(&marker).is_err());
        assert!(first_batch(true).finish(true, String::new()).is_err());
        let mut invalid = first_batch(true);
        assert!(invalid.line("recycle 0").is_err());
        assert!(invalid.line(&format!("{marker} extra")).is_err());
        invalid.line(&format!("at {AT_ONCE}")).unwrap();
        assert!(invalid.line(&marker).is_err());

        let mut retired = first_batch(true);
        assert_eq!(retired.line(&marker).unwrap(), Some(ChildEvent::Recycling));
        assert!(retired.line(&format!("at {AT_ONCE}")).is_err());
        assert_eq!(retired.finish(true, String::new()).unwrap().completed, AT_ONCE);
        let mut unclean = first_batch(true);
        unclean.line(&marker).unwrap();
        assert!(unclean.finish(false, "bad exit".into()).is_err());
    }

    #[test]
    fn pipeline_batches_balance_small_catalogues_and_bound_large_batches() {
        let keys: Vec<_> = (0..1000).collect();
        assert!(pipeline_batches(&[], 8).is_empty());
        for (count, workers) in [(3, 8), (9, 8), (37, 6), (1000, 8)] {
            let batches = pipeline_batches(&keys[..count], workers);
            assert_eq!(batches.len(), count.div_ceil(AT_ONCE).max(count.min(workers)));
            assert!(batches.iter().all(|batch| !batch.is_empty() && batch.len() <= AT_ONCE));
            let sizes: Vec<_> = batches.iter().map(|batch| batch.len()).collect();
            assert!(sizes.first().unwrap() - sizes.last().unwrap() <= 1);
            assert_eq!(batches.into_iter().flatten().copied().collect::<Vec<_>>(), keys[..count]);
        }
    }

    #[test]
    fn failed_records_only_apply_to_the_current_fingerprint() {
        let records = format!(
            "{FIRST} legacy crash\n{OLD} {SECOND} old driver crash\n{CURRENT} {THIRD} current crash\n{CURRENT} malformed truncated\n{CURRENT}\n"
        );
        assert_eq!(recorded(&records, CURRENT), HashSet::from([THIRD]));
        assert_eq!(recorded(&records, OLD), HashSet::from([SECOND]));
        assert!(recorded(&records, "1111222233334444").is_empty());
        let keys = [FIRST, SECOND, THIRD].map(str::to_owned);
        assert_eq!(selected(&keys, &HashSet::new(), &recorded(&records, CURRENT), &EarlyPipelines::default(), false, false, None), vec![0, 1]);
    }

    #[test]
    fn refusal_records_require_the_exact_executable_and_context() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("engine.exe");
        std::fs::write(&program, b"engine one").unwrap();
        let record = refusal_file(dir.path(), &program, CURRENT).unwrap();
        std::fs::write(&record, format!("{FIRST} unsupported-v1\n")).unwrap();
        let changed_context = refusal_file(dir.path(), &program, OLD).unwrap();
        assert!(stable_refusals(&read_refusals(&changed_context)).is_empty());
        std::fs::write(&program, b"engine two").unwrap();
        let changed_program = refusal_file(dir.path(), &program, CURRENT).unwrap();
        assert!(stable_refusals(&read_refusals(&changed_program)).is_empty());
        assert_eq!(stable_refusals(&read_refusals(&record)), HashSet::from([FIRST]));
    }

    #[test]
    fn only_typed_refusals_are_saved_and_again_retries_them() {
        let refusal = WorkerResult::Unsupported(Some(CURRENT.to_owned()));
        assert_eq!(refusal.refusal_record(Some(CURRENT), false), Some("unsupported-v1"));
        assert_eq!(refusal.refusal_record(Some(OLD), false), None);
        assert_eq!(refusal.refusal_record(None, false), None);
        assert_eq!(WorkerResult::Unsupported(None).refusal_record(Some(CURRENT), false), None);
        assert_eq!(WorkerResult::Retry.refusal_record(Some(CURRENT), false), None);
        assert_eq!(WorkerResult::Retry.refusal_record(Some(CURRENT), true), Some("retry-v1"));
        assert_eq!(WorkerResult::Prepared.refusal_record(Some(CURRENT), true), Some("retry-v1"));

        let text = format!("{CURRENT} {THIRD} old-crash\n{FIRST} unsupported-v1\n{FOURTH} unsupported-v1\n{FOURTH} retry-v1\n{SECOND} unsupported-v1");
        let unsupported = stable_refusals(&text);
        assert_eq!(unsupported, HashSet::from([FIRST]));
        let keys = [FIRST, SECOND, THIRD, FOURTH].map(str::to_owned);
        let bad = HashSet::from([THIRD]);
        let early = EarlyPipelines::default();
        assert_eq!(selected(&keys, &unsupported, &bad, &early, false, false, None), [1, 3]);
        assert_eq!(selected(&keys, &unsupported, &bad, &early, true, false, None), [0, 1, 3]);
    }

    #[test]
    fn selection_preserves_used_priority_and_resumes_successes() {
        let keys = [SECOND, FOURTH, FIRST, THIRD].map(str::to_owned);
        let done = HashSet::from([SECOND]);
        let bad = HashSet::from([FIRST]);
        let early_text = format!("{SECOND}\n{FOURTH}\n");
        let early = EarlyPipelines::read(&early_text, "", CURRENT);
        assert_eq!(selected(&keys, &done, &bad, &early, false, false, None), vec![1, 3]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, true, None), vec![1]);
        assert_eq!(selected(&keys, &done, &bad, &early, true, false, None), vec![0, 1, 3]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, false, Some(1)), vec![1]);
        assert!(selected(&keys, &done, &bad, &early, false, false, Some(0)).is_empty());
        let completed = format!("{OLD} {FIRST}\n{CURRENT} {SECOND}\n");
        assert_eq!(recorded(&completed, CURRENT), done);
    }

    #[test]
    fn compatible_first_use_ranks_only_eligible_early_jobs() {
        let keys = [FOURTH, FIRST, THIRD, SECOND].map(str::to_owned);
        let membership = format!("{THIRD}\n{FOURTH}\n{SECOND}\n");
        let order = format!("{FIRST_USE_FORMAT} {CURRENT}\r\n{FIRST}\r\n{FOURTH}\r\ntruncated\r\n{THIRD}\r\n{FOURTH}\r\n");
        let early = EarlyPipelines::read(&membership, &order, CURRENT);
        let empty = HashSet::new();
        let all = selected(&keys, &empty, &empty, &early, false, false, None);
        assert_eq!(all, [0, 2, 3, 1]);
        assert_eq!(selected(&keys, &empty, &empty, &early, false, true, None), [0, 2, 3]);
        assert_eq!(selected(&keys, &empty, &empty, &early, false, false, Some(2)), [2, 3]);
        let done = HashSet::from([THIRD]);
        let bad = HashSet::from([FOURTH]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, true, None), [3]);
        for workers in [1, 2, 4, 6, 8] {
            let scheduled: Vec<_> = pipeline_batches(&all, workers).into_iter().flatten().copied().collect();
            assert_eq!(scheduled, all);
        }
    }

    #[test]
    fn pipeline_stall_priority_reorders_only_selected_compatible_early_jobs() {
        let keys = [FOURTH, SECOND, FIRST, THIRD].map(str::to_owned);
        let membership = format!("{FIRST}\n{SECOND}\n{THIRD}\n");
        let order = format!("{FIRST_USE_FORMAT} {CURRENT}\n{FIRST}\n{THIRD}\n{SECOND}\n");
        let stalls = format!(
            "{} {CURRENT}\n{FIRST} 75 0\n{SECOND} 800 2\n{THIRD} 800 1\n{FOURTH} 9000 0\n{SECOND} 500 0\n{FIRST} 60001 0\n",
            known::STALL_HINT_LEGACY_FORMAT,
        );
        let make = |stamp| EarlyPipelines::read(&membership, &order, CURRENT).with_stalls(&stalls, stamp);
        let empty = HashSet::new();
        let current = make(Some(CURRENT));
        assert_eq!(current.stalls.len(), 3);
        assert_eq!(selected(&keys, &empty, &empty, &current, false, false, None), [3, 1, 2, 0]);
        // The highest hint is excluded by the unchanged limit membership.
        assert_eq!(selected(&keys, &empty, &empty, &current, false, true, Some(2)), [1, 2]);
        let completed = HashSet::from([THIRD]);
        let crashed = HashSet::from([SECOND]);
        assert_eq!(selected(&keys, &completed, &crashed, &current, false, false, None), [2, 0]);
        assert_eq!(selected(&keys, &completed, &crashed, &current, true, false, None), [3, 2, 0]);
        for stale in [make(Some(OLD)), make(None)] {
            assert!(stale.stalls.is_empty());
            assert_eq!(selected(&keys, &empty, &empty, &stale, false, false, None), [2, 3, 1, 0]);
        }
        let missing_order = EarlyPipelines::read(&membership, "", CURRENT).with_stalls(&stalls, Some(CURRENT));
        assert_eq!(selected(&keys, &empty, &empty, &missing_order, false, true, Some(2)), [1, 2]);
    }

    #[test]
    fn pipeline_stall_priority_rejects_corrupt_or_oversized_hints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(known::STALL_HINT_FILE);
        let read = || read_hint(dir.path(), known::STALL_HINT_FILE, STALL_HINT_BYTES);
        std::fs::write(&path, vec![b' '; STALL_HINT_BYTES as usize + 1]).unwrap();
        assert!(read().is_empty());
        std::fs::write(&path, b"\xff").unwrap();
        assert!(read().is_empty());
        let text = format!("{} {CURRENT}\n{FIRST} 0 50 0\n{FIRST} 1 40 0\n{FIRST} 1 NaN 0\n{FIRST} 1 70 extra\n{FIRST} 2 100 1 trailing\n{SECOND} 1 100 2\n", known::STALL_HINT_FORMAT);
        std::fs::write(&path, text).unwrap();
        let content = read();
        let member = format!("{FIRST}\n{SECOND}\n");
        let early = EarlyPipelines::read(&member, "", CURRENT).with_stalls(&content, Some(CURRENT));
        assert_eq!(early.stalls.keys().copied().collect::<Vec<_>>(), [SECOND]);
    }

    #[test]
    fn pipeline_stall_priority_prefers_repeated_frames_to_one_long_wait() {
        let keys = [FIRST, SECOND, THIRD].map(str::to_owned);
        let membership = format!("{FIRST}\n{SECOND}\n");
        let stalls = format!(
            "{} {CURRENT}\n{FIRST} 1 3000 0\n{SECOND} 12 120 1\n{THIRD} 44 999 2\n",
            known::STALL_HINT_FORMAT,
        );
        let early = EarlyPipelines::read(&membership, "", CURRENT).with_stalls(&stalls, Some(CURRENT));
        let empty = HashSet::new();
        assert_eq!(selected(&keys, &empty, &empty, &early, false, false, None), [1, 0, 2]);
    }

    #[test]
    fn pipeline_compile_cost_targets_short_warm_pass_after_eligibility() {
        let keys = [FIRST, SECOND, THIRD, FOURTH].map(str::to_owned);
        let membership = format!("{FIRST}\n{SECOND}\n{THIRD}\n");
        let stalls = format!("{} {CURRENT}\n{FIRST} 100 500 0\n{SECOND} 20 60 1\n{THIRD} 40 500 2\n", known::STALL_HINT_FORMAT);
        let source = blake3::hash(stalls.as_bytes());
        let costs = format!("{} {CURRENT} {}\n{FIRST} 1000\n{SECOND} 10\n{THIRD} 0\n{FOURTH} 1\n", known::STALL_COST_FORMAT, source.to_hex());
        let legacy = || EarlyPipelines::read(&membership, "", CURRENT).with_stalls(&stalls, Some(CURRENT));
        let empty = HashSet::new();
        assert_eq!(selected(&keys, &empty, &empty, &legacy(), false, true, Some(1)), [0]);
        let early = legacy().with_compile_costs(&costs, &stalls, Some(CURRENT));
        assert_eq!(early.compile_ms.len(), 2);
        assert_eq!(early.median_compile_ms, Some(505));
        assert_eq!(selected(&keys, &empty, &empty, &early, false, true, Some(1)), [1]);
        assert_eq!(selected(&keys, &empty, &empty, &early, false, false, None), [1, 0, 2, 3]);
        assert_eq!(selected(&keys, &HashSet::from([SECOND]), &empty, &early, false, true, Some(1)), [0]);
        assert_eq!(selected(&keys, &empty, &HashSet::from([SECOND]), &early, true, true, Some(1)), [0]);

        let changed = format!("{stalls}\n");
        for (trace, context) in [(&changed, Some(CURRENT)), (&stalls, Some(OLD)), (&stalls, None)] {
            let stale = legacy().with_compile_costs(&costs, trace, context);
            assert!(stale.compile_ms.is_empty());
            assert_eq!(selected(&keys, &empty, &empty, &stale, false, true, Some(1)), [0]);
        }
    }

    #[test]
    fn missing_and_stale_first_use_hints_keep_the_historical_order() {
        let keys = [FOURTH, FIRST, THIRD, SECOND].map(str::to_owned);
        let membership = format!("{THIRD}\n{FOURTH}\n{SECOND}\n");
        let stale = format!("{FIRST_USE_FORMAT} {OLD}\n{FOURTH}\n{THIRD}\n");
        let unknown = format!("COASTLINE_PIPELINE_ORDER_V2 {CURRENT}\n{FOURTH}\n");
        for hint in ["", &stale, &unknown] {
            let early = EarlyPipelines::read(&membership, hint, CURRENT);
            assert_eq!(selected(&keys, &HashSet::new(), &HashSet::new(), &early, false, false, None), [3, 2, 0, 1]);
        }
    }

    #[test]
    fn invalid_or_excessive_first_use_files_are_ignored() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read_first_use(directory.path()).is_empty());
        let path = directory.path().join(FIRST_USE_FILE);
        std::fs::write(&path, [0xff]).unwrap();
        assert!(read_first_use(directory.path()).is_empty());
        std::fs::write(&path, vec![b' '; FIRST_USE_BYTES as usize + 1]).unwrap();
        assert!(read_first_use(directory.path()).is_empty());
        std::fs::write(&path, b"bounded data").unwrap();
        assert_eq!(read_first_use(directory.path()), "bounded data");
    }

    #[test]
    fn child_protocol_requires_every_requested_completion() {
        assert!(ChildProgress::new(&[7, 11]).finish(true, String::new()).is_err());
        let mut partial = ChildProgress::new(&[7, 11]);
        assert_eq!(partial.line("at 7").unwrap(), Some(ChildEvent::Started));
        assert_eq!(partial.line("made 7 10.25 1").unwrap(), Some(ChildEvent::Completed { n: 7, ms: 10.25, result: WorkerResult::Prepared }));
        assert!(partial.finish(true, String::new()).is_err());
        let mut complete = ChildProgress::new(&[7, 11]);
        assert_eq!(complete.line("runtime selection diagnostic").unwrap(), None);
        for line in ["at 7", "made 7 10.25 1", "at 11", "made 11 0 0"] {
            complete.line(line).unwrap();
        }
        assert_eq!(complete.finish(true, String::new()).unwrap(), ChildOutcome { completed: 2, crashed: None, deferred: false });
    }

    #[test]
    fn child_protocol_preserves_legacy_results_and_checks_a_typed_refusal_stamp() {
        let stamp = "0123456789abcdef".repeat(4);
        let mut progress = ChildProgress::new(&[7, 11, 12]);
        progress.line("at 7").unwrap();
        assert_eq!(progress.line("made 7 1 0").unwrap(), Some(ChildEvent::Completed { n: 7, ms: 1.0, result: WorkerResult::Retry }));
        progress.line("at 11").unwrap();
        for line in ["made 11 0 unsupported", "made 11 0 unsupported bad", "made 11 0 unsupported - extra"] {
            assert!(progress.line(line).is_err());
        }
        assert_eq!(progress.line(&format!("made 11 0 unsupported {stamp}")).unwrap(), Some(ChildEvent::Completed {
            n: 11, ms: 0.0, result: WorkerResult::Unsupported(Some(stamp)),
        }));
        progress.line("at 12").unwrap();
        assert_eq!(progress.line("made 12 0 unsupported -").unwrap(), Some(ChildEvent::Completed {
            n: 12, ms: 0.0, result: WorkerResult::Unsupported(None),
        }));
        assert_eq!(progress.finish(true, String::new()).unwrap().completed, 3);
    }

    #[test]
    fn child_protocol_rejects_wrong_order_and_invalid_records() {
        for line in ["at 11", "at 99999999", "at 7 extra", "at invalid", "made 7 1 1"] {
            assert!(ChildProgress::new(&[7, 11]).line(line).is_err(), "accepted {line}");
        }
        for line in ["at 7", "at 11", "made 11 1 1", "made 7 NaN 1", "made 7 inf 1", "made 7 -1 1", "made 7 1 2", "made 7 1 1 extra", "made 7 1"] {
            let mut progress = ChildProgress::new(&[7, 11]);
            progress.line("at 7").unwrap();
            assert!(progress.line(line).is_err(), "accepted {line}");
        }
        let mut duplicate = ChildProgress::new(&[7]);
        duplicate.line("at 7").unwrap();
        duplicate.line("made 7 1 1").unwrap();
        assert!(duplicate.line("made 7 1 1").is_err());
    }

    #[test]
    fn child_failure_without_an_active_pipeline_is_infrastructure_error() {
        assert!(ChildProgress::new(&[7]).finish(false, "exit 1".to_owned()).is_err());
        let mut between = ChildProgress::new(&[7, 11]);
        between.line("at 7").unwrap();
        between.line("made 7 1 1").unwrap();
        assert!(between.finish(false, "exit 1".to_owned()).is_err());
        let mut active = ChildProgress::new(&[7, 11]);
        for line in ["at 7", "made 7 1 1", "at 11"] {
            active.line(line).unwrap();
        }
        assert_eq!(active.finish(false, "hung".to_owned()).unwrap(), ChildOutcome { completed: 1, crashed: Some("hung".to_owned()), deferred: false });
    }

    #[test]
    fn missing_worker_executable_is_not_successful_preparation() {
        let missing = std::env::temp_dir().join(format!("coastline-missing-worker-{}-{}.exe", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        assert!(!missing.exists());
        let launch = WorkerLaunch { executable: missing.clone(), working_directory: std::env::current_dir().unwrap() };
        let mut command = launch.command();
        command.stdout(Stdio::piped());
        let error = child_command(&mut command, &[7], |_, _, _| panic!("missing process completed work")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("starting a shader compiler worker"));
        assert!(message.contains(&format!("executable={missing:?} (exists=false)")), "{message}");
        assert!(message.contains(&format!("working_directory={:?}", launch.working_directory)), "{message}");
        assert!(error.downcast_ref::<std::io::Error>().unwrap().raw_os_error().is_some(), "the OS launch error was lost");
    }

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!("coastline worker {label} ü-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_worker_directory_reports_paths_without_completing_work() {
        let directory = TestDirectory::new("missing cwd");
        let missing = directory.0.join("removed");
        let mut command = fixture_command("complete");
        command.current_dir(&missing);
        let error = child_command(&mut command, &[7, 11], |_, _, _| panic!("worker with missing cwd completed work")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&format!("working_directory={missing:?} (exists=false)")), "{message}");
        assert!(message.contains("exists=true, is_file=true"), "the executable was not identified: {message}");
        assert!(error.downcast_ref::<std::io::Error>().unwrap().raw_os_error().is_some(), "the OS launch error was lost");
    }

    fn fixture_command(mode: &str) -> Command {
        fixture_command_with_launch(mode, &WorkerLaunch::capture().unwrap())
    }

    fn fixture_command_with_launch(mode: &str, launch: &WorkerLaunch) -> Command {
        let mut command = launch.command();
        command.args(["--exact", "warm::tests::worker_fixture_process", "--nocapture", "--test-threads=1"])
            .env("COASTLINE_WARM_TEST_CHILD", mode)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        command
    }

    #[test]
    fn worker_fixture_process() {
        let Ok(mode) = std::env::var("COASTLINE_WARM_TEST_CHILD") else { return };
        if mode == "batch" {
            let expected = std::env::var_os("COASTLINE_WARM_TEST_CWD").unwrap();
            assert_eq!(std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap(), std::fs::canonicalize(expected).unwrap());
            println!(); // Separate protocol output from the test harness prefix.
            for n in std::env::var("COASTLINE_WARM_TEST_INDICES").unwrap().split(',') {
                let n: usize = n.parse().unwrap();
                println!("at {n}\nmade {n} 1.25 1");
            }
            std::io::stdout().flush().unwrap();
            std::process::exit(0);
        }
        if mode == "pinned-cwd" {
            // Change the ambient directory only inside this isolated process;
            // sibling tests and their workers keep their own launch context.
            let launch = WorkerLaunch::capture().unwrap();
            let elsewhere = TestDirectory::new("ambient cwd");
            std::env::set_current_dir(&elsewhere.0).unwrap();
            let mut command = fixture_command_with_launch("batch", &launch);
            command.env("COASTLINE_WARM_TEST_CWD", &launch.working_directory)
                .env("COASTLINE_WARM_TEST_INDICES", "7");
            let result = child_command(&mut command, &[7], |_, _, _| Ok(()));
            std::env::set_current_dir(&launch.working_directory).unwrap();
            drop(elsewhere);
            assert_eq!(result.unwrap(), ChildOutcome { completed: 1, crashed: None, deferred: false });
            println!("\nat 7\nmade 7 1.25 1");
            std::io::stdout().flush().unwrap();
            std::process::exit(0);
        }
        if matches!(mode.as_str(), "reuse-complete" | "reuse-recycle" | "reuse-next-hangs") {
            println!();
            for n in 0..AT_ONCE {
                println!("at {n}\nmade {n} 1.25 1");
            }
            if mode == "reuse-recycle" {
                println!("recycle {AT_ONCE}");
            } else {
                println!("at {AT_ONCE}");
                if mode == "reuse-complete" {
                    println!("made {AT_ONCE} 2.50 0");
                }
            }
            std::io::stdout().flush().unwrap();
            if mode == "reuse-next-hangs" {
                std::thread::sleep(Duration::from_secs(10));
            }
            std::process::exit(0);
        }
        if matches!(mode.as_str(), "hang" | "closed-stdout" | "refresh" | "last-hangs") {
            println!("\nat 7");
            std::io::stdout().flush().unwrap();
            if mode == "last-hangs" {
                println!("made 7 1.25 1\nat 11");
                std::io::stdout().flush().unwrap();
            }
            if mode == "closed-stdout" {
                use std::os::windows::io::{AsRawHandle, FromRawHandle};
                // SAFETY: this isolated fixture process deliberately closes its
                // pipe and never touches stdout again before being killed/exiting.
                let output = unsafe { std::fs::File::from_raw_handle(std::io::stdout().as_raw_handle()) };
                drop(output);
            }
            if mode == "refresh" {
                std::thread::sleep(Duration::from_secs(2));
                println!("made 7 1.25 1\nat 11");
                std::io::stdout().flush().unwrap();
                std::thread::sleep(Duration::from_secs(2));
                println!("made 11 2.50 0");
                std::io::stdout().flush().unwrap();
                std::process::exit(0);
            }
            std::thread::sleep(Duration::from_secs(10));
            std::process::exit(0);
        }
        // Start on a new line after the test harness's test-name prefix.
        if mode == "invalid" {
            println!("\nat 99999999");
        } else if mode != "silent" {
            println!("\nat 7\nmade 7 1.25 1\nat 11");
            if mode == "complete" {
                println!("made 11 2.50 0");
            }
        }
        std::io::stdout().flush().unwrap();
        if mode == "hold" {
            std::thread::sleep(Duration::from_secs(10));
        }
        std::process::exit(if mode == "crash" { 37 } else { 0 });
    }

    #[test]
    fn replacement_workers_keep_the_captured_working_directory() {
        let outcome = child_command(&mut fixture_command("pinned-cwd"), &[7], |_, _, _| Ok(())).unwrap();
        assert_eq!(outcome, ChildOutcome { completed: 1, crashed: None, deferred: false });
    }

    #[test]
    fn replacement_workers_complete_repeated_batches_at_supported_counts() {
        // Three whole 40-pipeline batches per slot require fresh processes;
        // verify every completion exactly once at each supported concurrency.
        let directory = TestDirectory::new("repeated batches");
        let launch = WorkerLaunch { working_directory: directory.0.clone(), ..WorkerLaunch::capture().unwrap() };
        for jobs in [1, 2, 4, 6, 8, 12, 16] {
            let observed = Mutex::new(Vec::new());
            std::thread::scope(|s| {
                for worker in 0..jobs {
                    let (launch, observed) = (&launch, &observed);
                    s.spawn(move || {
                        for generation in 0..3 {
                            let first = (worker * 3 + generation) * AT_ONCE;
                            let expected: Vec<usize> = (first..first + AT_ONCE).collect();
                            let indices = expected.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
                            let mut command = fixture_command_with_launch("batch", launch);
                            command.env("COASTLINE_WARM_TEST_CWD", &launch.working_directory)
                                .env("COASTLINE_WARM_TEST_INDICES", indices);
                            let mut completed = Vec::new();
                            let outcome = child_command(&mut command, &expected, |n, _, there| {
                                assert_eq!(there, WorkerResult::Prepared);
                                completed.push(n);
                                Ok(())
                            }).unwrap();
                            assert_eq!(outcome, ChildOutcome { completed: AT_ONCE, crashed: None, deferred: false });
                            assert_eq!(completed, expected);
                            lock(observed).extend(completed);
                        }
                    });
                }
            });
            let mut completed = observed.into_inner().unwrap();
            completed.sort_unstable();
            assert_eq!(completed, (0..jobs * 3 * AT_ONCE).collect::<Vec<_>>());
        }
    }

    #[test]
    fn real_worker_process_reports_only_observed_completions() {
        let mut observed = Vec::new();
        let outcome = child_command(&mut fixture_command("complete"), &[7, 11], |n, ms, there| {
            observed.push((n, ms, there));
            Ok(())
        }).unwrap();
        assert_eq!(observed, vec![(7, 1.25, WorkerResult::Prepared), (11, 2.5, WorkerResult::Retry)]);
        assert_eq!(outcome, ChildOutcome { completed: 2, crashed: None, deferred: false });
        let silent = child_command(&mut fixture_command("silent"), &[7, 11], |_, _, _| panic!("silent worker completed work"));
        assert!(silent.unwrap_err().to_string().contains("reporting 0 of 2"));
        let partial = child_command(&mut fixture_command("partial"), &[7, 11], |_, _, _| Ok(()));
        assert!(partial.unwrap_err().to_string().contains("reporting 1 of 2"));
        let invalid = child_command(&mut fixture_command("invalid"), &[7, 11], |_, _, _| panic!("invalid worker completed work"));
        assert!(invalid.unwrap_err().to_string().contains("out of order"));
        let crash = child_command(&mut fixture_command("crash"), &[7, 11], |_, _, _| Ok(())).unwrap();
        assert_eq!(crash.completed, 1);
        assert!(crash.crashed.is_some());
    }

    #[test]
    fn persistent_warm_worker_pipe_survives_batch_reuse_and_keeps_the_watchdog() {
        let these: Vec<usize> = (0..=AT_ONCE).collect();
        for (mode, completed, crashed) in [
            ("reuse-complete", AT_ONCE + 1, None),
            ("reuse-recycle", AT_ONCE, None),
            ("reuse-next-hangs", AT_ONCE, Some("hung for 2 s")),
        ] {
            let mut seen = Vec::new();
            let actual = supervise_child(&mut fixture_command(mode), &these, |key, _, _| {
                seen.push(key);
                Ok(())
            }, Duration::from_secs(2), LAUNCH_STALL, || false, true).unwrap();
            assert_eq!(seen, these[..completed]);
            assert_eq!(actual.completed, completed);
            assert_eq!(actual.crashed.as_deref(), crashed);
            assert!(!actual.deferred);
        }
    }

    #[test]
    fn worker_without_output_pipe_is_not_successful_preparation() {
        let mut command = fixture_command("silent");
        command.stdout(Stdio::null());
        let error = child_command(&mut command, &[7], |_, _, _| panic!("unobserved worker completed work")).unwrap_err();
        assert!(error.to_string().contains("no output pipe"));
    }

    #[test]
    fn completed_worker_notifies_watchdog_without_waiting_for_poll() {
        let (completion, completed) = mpsc::channel();
        let (observed, observation) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let expired = watchdog_expired(completed, Duration::from_secs(30), || Some(WorkerDeadline::Hang)).is_some();
            observed.send(expired).unwrap();
        });
        drop(completion);
        // This is a generous lifecycle bound, not a sub-millisecond speed
        // assertion. A completion must interrupt even a deliberately long wait.
        assert_eq!(observation.recv_timeout(Duration::from_secs(5)).unwrap(), false);
        waiter.join().unwrap();
    }

    #[test]
    fn worker_stdout_closure_does_not_disable_hang_deadline() {
        {
            use std::io::Read;
            let mut probe = fixture_command("closed-stdout").spawn().unwrap();
            let mut output = probe.stdout.take().unwrap();
            let probe = Mutex::new(probe);
            let (completion, _) = mpsc::channel();
            let _cleanup = ChildScope { process: &probe, completion: Some(completion) };
            let mut text = String::new();
            output.read_to_string(&mut text).unwrap();
            assert!(text.contains("at 7"));
            assert!(lock(&probe).try_wait().unwrap().is_none(), "fixture did not close stdout while remaining alive");
        }
        let outcome = child_command_with_deadline(&mut fixture_command("closed-stdout"), &[7], |_, _, _| {
            panic!("unfinished worker reported a completion");
        }, Duration::from_secs(2)).unwrap();
        assert_eq!(outcome.completed, 0);
        assert_eq!(outcome.crashed.as_deref(), Some("hung for 2 s"));
    }

    #[test]
    fn launch_preparation_defers_only_the_last_started_pipeline() {
        let mut observed = Vec::new();
        let outcome = supervise_child(&mut fixture_command("last-hangs"), &[7, 11], |n, _, _| {
            observed.push(n);
            Ok(())
        }, Duration::from_secs(5), Duration::from_millis(500), || true, false).unwrap();
        assert_eq!(observed, [7]);
        assert_eq!(outcome, ChildOutcome { completed: 1, crashed: None, deferred: true });

        let outcome = supervise_child(&mut fixture_command("hang"), &[7, 11], |_, _, _| {
            panic!("unfinished worker reported a completion");
        }, Duration::from_secs(2), Duration::from_millis(500), || true, false).unwrap();
        assert_eq!(outcome, ChildOutcome { completed: 0, crashed: Some("hung for 2 s".to_owned()), deferred: false });

        let outcome = supervise_child(&mut fixture_command("hang"), &[7], |_, _, _| {
            panic!("unfinished worker reported a completion");
        }, Duration::from_secs(2), Duration::from_millis(500), || false, false).unwrap();
        assert_eq!(outcome, ChildOutcome { completed: 0, crashed: Some("hung for 2 s".to_owned()), deferred: false });
    }

    #[test]
    fn worker_hang_with_open_stdout_is_killed() {
        let outcome = child_command_with_deadline(&mut fixture_command("hang"), &[7], |_, _, _| {
            panic!("hung worker reported a completion");
        }, Duration::from_secs(2)).unwrap();
        assert_eq!(outcome.completed, 0);
        assert_eq!(outcome.crashed.as_deref(), Some("hung for 2 s"));
    }

    #[test]
    fn worker_activity_refreshes_hang_deadline() {
        let mut observed = Vec::new();
        // Total work lasts four seconds, but neither pipeline is silent for
        // three. A deadline measured only from process start would kill it.
        let outcome = child_command_with_deadline(&mut fixture_command("refresh"), &[7, 11], |n, _, there| {
            observed.push((n, there));
            Ok(())
        }, Duration::from_secs(3)).unwrap();
        assert_eq!(observed, vec![(7, WorkerResult::Prepared), (11, WorkerResult::Retry)]);
        assert_eq!(outcome, ChildOutcome { completed: 2, crashed: None, deferred: false });
    }

    #[test]
    fn worker_callback_panic_stops_child_and_watchdog() {
        {
            let probe = Mutex::new(fixture_command("hold").spawn().unwrap());
            let (completion, completed) = mpsc::channel();
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _cleanup = ChildScope { process: &probe, completion: Some(completion) };
                panic!("intentional fixture scope-unwind panic");
            })).is_err();
            assert!(panicked);
            assert!(lock(&probe).try_wait().unwrap().is_some(), "unwinding left the worker alive");
            assert_eq!(completed.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
        let (result, observed) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let panicked = std::panic::catch_unwind(|| {
                let _ = child_command(&mut fixture_command("hold"), &[7, 11], |_, _, _| {
                    panic!("intentional fixture completion-callback panic");
                });
            }).is_err();
            result.send(panicked).unwrap();
        });
        // The fixture keeps stdout open for ten seconds. Unwinding must reap
        // it and wake the watchdog, rather than waiting for the hang deadline.
        assert!(observed.recv_timeout(Duration::from_secs(5)).unwrap());
        worker.join().unwrap();
    }

    #[test]
    fn synthetic_short_worker_teardown_timing() {
        // Reproduce the previous completion polling around the same synthetic
        // child. This reports a local measurement; there is no timing threshold
        // and no assumption about shader/gameplay speed.
        let finished = AtomicBool::new(false);
        let before = Instant::now();
        let baseline = std::thread::scope(|s| {
            s.spawn(|| {
                while !finished.load(Ordering::Relaxed) {
                    std::thread::sleep(WATCHDOG_CHECK);
                }
            });
            let output = fixture_command("complete").output();
            finished.store(true, Ordering::Relaxed);
            output
        }).unwrap();
        let polling_ms = before.elapsed().as_secs_f64() * 1000.0;
        assert!(baseline.status.success());
        assert!(String::from_utf8(baseline.stdout).unwrap().contains("made 11 2.50 0"));
        let before = Instant::now();
        let outcome = child_command(&mut fixture_command("complete"), &[7, 11], |_, _, _| Ok(())).unwrap();
        let notified_ms = before.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(outcome, ChildOutcome { completed: 2, crashed: None, deferred: false });
        println!("synthetic short-worker teardown: polling_reference_ms={polling_ms:.3}; notified_ms={notified_ms:.3}; no gameplay measurement");
    }

    #[test]
    fn host_pipeline_library_requires_a_small_explicit_used_budget() {
        assert!(check_host_library_options(None, Some(3), true, false).is_ok());
        assert!(check_host_library_options(Some(2), Some(HOST_LIBRARY_LIMIT), true, false).is_ok());
        assert!(check_host_library_options(Some(0), Some(3), true, false).is_err());
        assert!(check_host_library_options(Some(HOST_LIBRARY_JOBS + 1), Some(3), true, false).is_err());
        assert!(check_host_library_options(None, None, true, false).is_err());
        assert!(check_host_library_options(None, Some(0), true, false).is_err());
        assert!(check_host_library_options(None, Some(HOST_LIBRARY_LIMIT + 1), true, false).is_err());
        assert!(check_host_library_options(None, Some(3), false, false).is_err());
        assert!(check_host_library_options(None, Some(3), true, true).is_err());
    }

    #[test]
    fn critical_library_selects_compatible_blockers_before_the_cap() {
        let (first, ignored, high, refused) = (
            "00000000000000000000000000000001", "00000000000000000000000000000002",
            "00000000000000000000000000000003", "00000000000000000000000000000004",
        );
        let keys = [first, ignored, high, refused].map(str::to_owned);
        let used = format!("{first}\n{ignored}\n{high}\n{refused}\n");
        let order = format!("{FIRST_USE_FORMAT} compatible\n{first}\n");
        let stalls = format!("{} compatible\n{high} 8 500 3\n{refused} 9 500 1\n", known::STALL_HINT_FORMAT);
        let early = EarlyPipelines::read(&used, &order, "compatible").with_stalls(&stalls, Some("compatible"));
        assert_eq!(selected_critical(&keys, &HashSet::from([refused]), &HashSet::new(), &early, 1), vec![2]);
        assert_eq!(selected_critical(&keys, &HashSet::from([refused]), &HashSet::new(), &early, 3), vec![2, 0]);
        let stale = EarlyPipelines::read(&used, &order, "stale").with_stalls(&stalls, Some("stale"));
        assert!(selected_critical(&keys, &HashSet::new(), &HashSet::new(), &stale, 3).is_empty());
    }

    #[test]
    fn critical_library_falls_back_to_exact_catalogue_keys_in_previous_first_use_order() {
        const PREVIOUS: &str = "5322250efbb44307";
        const CURRENT: &str = "fc03ff17b00d62e1";
        const FIRST: &str = "1b1a66a9f74087d3e80be848d64cb94e";
        const SECOND: &str = "5b7031706e37cbabfbef9ecdbd714a07";
        const TIMING_ONLY: &str = "423a5be9561a236428bf3b20a9fb6ad5";
        const MISSING: &str = "00000000000000000000000000000001";
        const UNOBSERVED: &str = "00000000000000000000000000000002";
        const REFUSED: &str = "00000000000000000000000000000003";
        const BAD: &str = "00000000000000000000000000000004";

        let keys = [SECOND, FIRST, TIMING_ONLY, UNOBSERVED, REFUSED, BAD].map(str::to_owned);
        let used = [MISSING, FIRST, SECOND, TIMING_ONLY, REFUSED, BAD].join("\n");
        let order = format!("{FIRST_USE_FORMAT} {PREVIOUS}\n{MISSING}\n{UNOBSERVED}\n{REFUSED}\n{BAD}\n{FIRST}\n{SECOND}\n");
        let stalls = format!("{} previous-context\n{TIMING_ONLY} 4 500 11\n", known::STALL_HINT_FORMAT);
        let early = EarlyPipelines::read(&used, &order, CURRENT).with_stalls(&stalls, Some("current-context"));
        let completed = HashSet::from([REFUSED]);
        let bad = HashSet::from([BAD]);
        assert_eq!(selected_critical(&keys, &completed, &bad, &early, 1), vec![1]);
        assert_eq!(selected_critical(&keys, &completed, &bad, &early, 12), vec![1, 0]);

        let current_stalls = format!("{} current-context\n{TIMING_ONLY} 4 500 11\n", known::STALL_HINT_FORMAT);
        let early = early.with_stalls(&current_stalls, Some("current-context"));
        assert_eq!(selected_critical(&keys, &completed, &bad, &early, 12), vec![2]);
    }

    #[test]
    fn critical_library_only_exempts_explicit_driver_only_builds_from_confirmation() {
        assert!(check_host_library_results(12, 10, 2, 0, 0, 10).is_ok());
        assert!(check_host_library_results(12, 9, 2, 1, 0, 12).is_err());
        assert!(check_host_library_results(12, 10, 2, 0, 0, 9).is_err());
        assert!(check_host_library_results(12, 9, 2, 0, 0, 12).is_err());
    }

    #[test]
    fn serial_critical_preflight_checkpoints_before_another_build() {
        use known::{LibraryPreparation, Preparation};

        assert!(checkpoint_critical_pipeline(true, true, Preparation::Prepared, LibraryPreparation::Confirmed));
        assert!(!checkpoint_critical_pipeline(true, true, Preparation::Prepared, LibraryPreparation::DriverOnlyStaticSamplers));
        assert!(!checkpoint_critical_pipeline(true, true, Preparation::Prepared, LibraryPreparation::Unconfirmed));
        assert!(!checkpoint_critical_pipeline(true, true, Preparation::Retry, LibraryPreparation::Unconfirmed));
        assert!(!checkpoint_critical_pipeline(true, false, Preparation::Prepared, LibraryPreparation::Confirmed));
        assert!(!checkpoint_critical_pipeline(false, true, Preparation::Prepared, LibraryPreparation::Confirmed));
    }
}

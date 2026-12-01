//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// Successful work and compiler failures both belong to one compatible
/// translator, driver, sampler order, program path and adapter. An older
/// failure must not hide a pipeline a newer translator can now prepare.
fn fingerprint() -> (String, String) {
    let program = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let card = victory_shader::emit::host::hardware_adapter().map(|(_, name, _)| name).unwrap_or_default();
    let mut h = blake3::Hasher::new();
    h.update(known::fingerprint().as_bytes());
    h.update(program.as_bytes());
    h.update(card.as_bytes());
    (h.finalize().to_hex()[..16].to_owned(), card)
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
        (key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())).then_some(key)
    }).collect()
}

fn selected(
    keys: &[String], done: &HashSet<&str>, bad: &HashSet<&str>, early: &HashSet<&str>,
    again: bool, used: bool, limit: Option<usize>,
) -> Vec<usize> {
    let mut all: Vec<usize> = (0..keys.len()).filter(|&n| {
        let key = keys[n].as_str();
        (again || !done.contains(key)) && !bad.contains(key) && (!used || early.contains(key))
    }).collect();
    // Previously requested pipelines first, the rest in stable key order.
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    all
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, these: Option<String>) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    // (A first preload on a PC no run has written pipelines down on yet: none known.)
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    // The driver keeps what is made here by program path and card: made by
    // another copy of this program, or on the other card of a PC with two, a
    // pipeline is not made for this one (v2026.11.27.8 made them all on an RTX
    // 5060 Ti while the runs played on the RTX 5070 beside it: black parts in
    // the picture where the 5070 had not made a pipeline yet).
    let (fingerprint, card) = fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let done = recorded(&listed, &fingerprint);
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad = recorded(&bad, &fingerprint);
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    let all = selected(&keys, &done, &bad, &early, again, used, limit);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    println!(
        "{} pipelines known, {} made before ({fingerprint}, on {card}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let stopped = AtomicBool::new(false);
    let failed = Mutex::new(None);
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                let work = || -> Result<()> {
                    while !stopped.load(Ordering::Relaxed) {
                        let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                        let mut rest = chunk;
                        while !rest.is_empty() && !stopped.load(Ordering::Relaxed) {
                            let outcome = child(rest, |n, ms, there| {
                                if ms >= SLOW_MS {
                                    writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]).context("recording a slow pipeline")?;
                                }
                                let mut state = lock(&state);
                                state.0.push(ms);
                                state.1 += usize::from(!there);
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
                            })?;
                            rest = &rest[outcome.completed..];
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
    if let Some(error) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(error.context("shader preparation incomplete; completed work has been kept"));
    }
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
    let (fingerprint, _) = fingerprint();
    let keys = known::keys(&dir);
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    let (bad, early, slow) = (read("warm-bad.txt"), read("early-pipelines.txt"), read("slow-pipelines.txt"));
    let bad = recorded(&bad, &fingerprint);
    let early: HashSet<&str> = early.lines().collect();
    let slow: HashSet<&str> = slow.lines().filter_map(|l| l.split(' ').next()).filter(|k| !k.is_empty()).collect();
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && (early.contains(key) || slow.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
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
                    let Some((_, there)) = came else { return };
                    made.fetch_add(usize::from(there), Ordering::Relaxed);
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
enum ChildEvent {
    Started,
    Completed { n: usize, ms: f64, there: bool },
}

#[derive(Debug, PartialEq)]
struct ChildOutcome {
    completed: usize,
    crashed: Option<String>,
}

/// Only a validated `at n` can identify a shader-specific crash. A process
/// that never started work, or omitted/out-of-order completion records,
/// indicates a preparation failure rather than a successfully drained batch.
struct ChildProgress<'a> {
    expected: &'a [usize],
    completed: usize,
    active: Option<usize>,
}

impl<'a> ChildProgress<'a> {
    fn new(expected: &'a [usize]) -> Self {
        Self { expected, completed: 0, active: None }
    }

    fn line(&mut self, line: &str) -> Result<Option<ChildEvent>> {
        let mut words = line.split_ascii_whitespace();
        let Some(kind @ ("at" | "made")) = words.next() else {
            // The executable may also print runtime-selection diagnostics.
            return Ok(None);
        };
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
        let there = match words.next() {
            Some("0") => false,
            Some("1") => true,
            _ => anyhow::bail!("compiler worker reported an invalid pipeline result"),
        };
        anyhow::ensure!(words.next().is_none(), "compiler worker reported extra completion fields");
        self.completed += 1;
        self.active = None;
        Ok(Some(ChildEvent::Completed { n, ms, there }))
    }

    fn finish(self, success: bool, why: String) -> Result<ChildOutcome> {
        if success {
            anyhow::ensure!(self.completed == self.expected.len() && self.active.is_none(),
                "compiler worker exited successfully after reporting {} of {} pipelines", self.completed, self.expected.len());
            return Ok(ChildOutcome { completed: self.completed, crashed: None });
        }
        anyhow::ensure!(self.active.is_some(),
            "compiler worker stopped outside a pipeline after {} of {} completions: {why}", self.completed, self.expected.len());
        Ok(ChildOutcome { completed: self.completed, crashed: Some(why) })
    }
}

/// Has a process make `these`; a shader crash is contained, but process or
/// protocol failures propagate so the launcher does not start after a false
/// preparation success.
fn child(these: &[usize], each: impl FnMut(usize, f64, bool) -> Result<()>) -> Result<ChildOutcome> {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let mut command = Command::new(std::env::current_exe().context("locating the compiler worker executable")?);
    command.args(["warm", "--these", &list.join(",")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(IDLE_PRIORITY_CLASS);
    child_command(&mut command, these, each)
}

fn child_command(command: &mut Command, these: &[usize], mut each: impl FnMut(usize, f64, bool) -> Result<()>) -> Result<ChildOutcome> {
    let mut process = command.spawn().context("starting a shader compiler worker")?;
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        let _ = process.wait();
        anyhow::bail!("shader compiler worker has no output pipe");
    };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut progress = ChildProgress::new(these);
    let (reported, status) = std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        let reported = (|| -> Result<()> {
            for line in BufReader::new(out).lines() {
                let line = line.context("reading shader compiler worker output")?;
                if let Some(event) = progress.line(&line)? {
                    *lock(&heard) = Instant::now();
                    if let ChildEvent::Completed { n, ms, there } = event {
                        each(n, ms, there)?;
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
        over.store(true, Ordering::Relaxed);
        (reported, status)
    });
    reported?;
    let status = status.context("waiting for the shader compiler worker")?;
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        format!("{status}")
    };
    progress.finish(status.success(), why)
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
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
    fn failed_records_only_apply_to_the_current_fingerprint() {
        let records = format!(
            "{FIRST} legacy crash\n{OLD} {SECOND} old driver crash\n{CURRENT} {THIRD} current crash\n{CURRENT} malformed truncated\n{CURRENT}\n"
        );
        assert_eq!(recorded(&records, CURRENT), HashSet::from([THIRD]));
        assert_eq!(recorded(&records, OLD), HashSet::from([SECOND]));
        assert!(recorded(&records, "1111222233334444").is_empty());
        let keys = [FIRST, SECOND, THIRD].map(str::to_owned);
        assert_eq!(selected(&keys, &HashSet::new(), &recorded(&records, CURRENT), &HashSet::new(), false, false, None), vec![0, 1]);
    }

    #[test]
    fn selection_preserves_used_priority_and_resumes_successes() {
        let keys = [SECOND, FOURTH, FIRST, THIRD].map(str::to_owned);
        let done = HashSet::from([SECOND]);
        let bad = HashSet::from([FIRST]);
        let early = HashSet::from([SECOND, FOURTH]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, false, None), vec![1, 3]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, true, None), vec![1]);
        assert_eq!(selected(&keys, &done, &bad, &early, true, false, None), vec![0, 1, 3]);
        assert_eq!(selected(&keys, &done, &bad, &early, false, false, Some(1)), vec![1]);
        assert!(selected(&keys, &done, &bad, &early, false, false, Some(0)).is_empty());
        let completed = format!("{OLD} {FIRST}\n{CURRENT} {SECOND}\n");
        assert_eq!(recorded(&completed, CURRENT), done);
    }

    #[test]
    fn child_protocol_requires_every_requested_completion() {
        assert!(ChildProgress::new(&[7, 11]).finish(true, String::new()).is_err());
        let mut partial = ChildProgress::new(&[7, 11]);
        assert_eq!(partial.line("at 7").unwrap(), Some(ChildEvent::Started));
        assert_eq!(partial.line("made 7 10.25 1").unwrap(), Some(ChildEvent::Completed { n: 7, ms: 10.25, there: true }));
        assert!(partial.finish(true, String::new()).is_err());
        let mut complete = ChildProgress::new(&[7, 11]);
        assert_eq!(complete.line("runtime selection diagnostic").unwrap(), None);
        for line in ["at 7", "made 7 10.25 1", "at 11", "made 11 0 0"] {
            complete.line(line).unwrap();
        }
        assert_eq!(complete.finish(true, String::new()).unwrap(), ChildOutcome { completed: 2, crashed: None });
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
        assert_eq!(active.finish(false, "hung".to_owned()).unwrap(), ChildOutcome { completed: 1, crashed: Some("hung".to_owned()) });
    }

    #[test]
    fn missing_worker_executable_is_not_successful_preparation() {
        let missing = std::env::temp_dir().join(format!("coastline-missing-worker-{}-{}.exe", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        assert!(!missing.exists());
        let mut command = Command::new(missing);
        command.stdout(Stdio::piped());
        let error = child_command(&mut command, &[7], |_, _, _| panic!("missing process completed work")).unwrap_err();
        assert!(error.to_string().contains("starting a shader compiler worker"));
    }

    fn fixture_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "warm::tests::worker_fixture_process", "--nocapture", "--test-threads=1"])
            .env("COASTLINE_WARM_TEST_CHILD", mode)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        command
    }

    #[test]
    fn worker_fixture_process() {
        let Ok(mode) = std::env::var("COASTLINE_WARM_TEST_CHILD") else { return };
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
        std::process::exit(if mode == "crash" { 37 } else { 0 });
    }

    #[test]
    fn real_worker_process_reports_only_observed_completions() {
        let mut observed = Vec::new();
        let outcome = child_command(&mut fixture_command("complete"), &[7, 11], |n, ms, there| {
            observed.push((n, ms, there));
            Ok(())
        }).unwrap();
        assert_eq!(observed, vec![(7, 1.25, true), (11, 2.5, false)]);
        assert_eq!(outcome, ChildOutcome { completed: 2, crashed: None });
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
    fn worker_without_output_pipe_is_not_successful_preparation() {
        let mut command = fixture_command("silent");
        command.stdout(Stdio::null());
        let error = child_command(&mut command, &[7], |_, _, _| panic!("unobserved worker completed work")).unwrap_err();
        assert!(error.to_string().contains("no output pipe"));
    }
}

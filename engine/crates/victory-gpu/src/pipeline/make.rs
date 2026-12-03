//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// A matching offline library entry is waiting on the cache-only worker.
    cache_queued: AtomicBool,
    /// First full-budget timeout frame, encoded as frame + 1. MAX means a
    /// later frame already nominated this pipeline for promotion.
    urgency_timeout: AtomicU64,
    /// A draw or a required scene pass asked for this pipeline. It can have
    /// been claimed speculatively and still be waiting for commit.
    requested: AtomicBool,
    #[cfg(feature = "diagnostics")]
    requested_at: OnceLock<Instant>,
    #[cfg(feature = "diagnostics")]
    claimed_at: OnceLock<Instant>,
    #[cfg(feature = "diagnostics")]
    permit_at: OnceLock<Instant>,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<&'static str>,
}

fn named(shaders: &[Arc<Shader>], name: &[u8]) -> bool {
    shaders
        .iter()
        .any(|s| s.stage == "compute" && s.container.windows(name.len()).any(|w| w == name))
}

/// Shader hashes whose pipelines are left out in every build
/// (`VICTORY_LEAVE_OUT=<16 hex digits>[,..]`; `VICTORY_SKIP_PIPELINES` does
/// the same in diagnostics builds only). The decal heap's
/// `CS_DefragHeap_ComputeRelocations` (02384a60fda6f2d0), translatable for
/// 32-lane hosts through host waves that meet by spinning, took 11.85 ms of
/// the card a frame in the first gameplay area (timing run, 2026-11-26).
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        std::env::var("VICTORY_LEAVE_OUT")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect()
    })
}

/// The light in the water's volume, in tiles (`water_shading:CS_TransmissionVolumetrics_Tiled`
/// and `_Tiled_LocalLights`, GTA VI 1.0.2.1): programs of one 64-lane wave a group, which a
/// host of 32-lane waves gets in the wave-wide form only (`victory_shader::emit`, 4 and 7
/// branches taken wave-wide). In that form they leave whole tiles of open water dark, around
/// boats, along shores and under bridges, and take about 15 ms of the card a frame (RTX 5070,
/// runs r_water1 and r_water3 of 2026-11-26: 25 fps with them, 30 without, the blocks gone;
/// fxceless/victory-fork's README of 2026-11-27 names the same two programs and form). Left
/// out there, the water has no light of its own depth (darker, bluer) and no blocks.
/// foxhound 0.2.0-pre.3 fixed the blocks (64-lane programs on 32-lane waves:
/// `VICTORY_LOOPS_WAVE`, `VICTORY_LDS_FIRST_INIT`), so they run now unless
/// `VICTORY_WATER_LIGHT=0` (an empty value, an earlier version's saved OFF, runs them too).
const WATER_LIGHT: [&str; 2] = ["5dc3b25986622949", "6f225b641c5b0708"];

fn water_light_left_out(shaders: &[Arc<Shader>]) -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| std::env::var_os("VICTORY_WATER_LIGHT").is_some_and(|v| v == "0"))
        && victory_shader::emit::host_settings()[0] == 32
        && shaders.iter().any(|s| WATER_LIGHT.contains(&s.hash.as_str()))
}

fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().contains(&s.hash)) {
        return Some("named in VICTORY_LEAVE_OUT, left out");
    }
    if water_light_left_out(shaders) {
        return Some("the water's tiled light on a host of 32-lane waves, left out (VICTORY_WATER_LIGHT=0)");
    }
    static SKIP_RT_RESOLVE: OnceLock<bool> = OnceLock::new();
    let skip_rt = *SKIP_RT_RESOLVE.get_or_init(|| {
        let builder = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        if builder {
            return false;
        }
        // Without BVH, ~1,000 CS_RaytracingResolve shaders shade no hits while
        // clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
        std::env::var_os("VICTORY_RT_RESOLVE").is_none_or(|v| v == "0")
    });
    if skip_rt && named(shaders, b"CS_RaytracingResolve") {
        return Some("shades ray-tracing hits without BVH, left out");
    }
    // The screen probes' ray activation runs without the structure builder
    // too: left out, the probes kept stale values and surfaces lit mostly by
    // them took a magenta or violet cast (papers on a wall, irises), at no
    // frame-rate gain (bisected and measured by a tester, issue #2 of the
    // public repository, 2026-11-27). `VICTORY_ACTIVATE_RAYS=0`: left out,
    // as before.
    static SKIP_ACTIVATE_RAYS: OnceLock<bool> = OnceLock::new();
    let skip_activate =
        *SKIP_ACTIVATE_RAYS.get_or_init(|| std::env::var_os("VICTORY_ACTIVATE_RAYS").is_some_and(|v| v == "0"));
    if skip_activate && named(shaders, b"CS_ScreenProbes_ActivateRays") {
        return Some("ray activation shader without BVH, left out");
    }
    None
}

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        matches!(
            s.hash.as_str(),
            "970c4fbb3b017c0e"
                | "068c90badc86f1fd"
                | "e4a7e088c7780ce8"
                | "ebe4e53f031f5249"
                | "2cc4c197ee29e291"
                | "369cbe906ea72764"
                // The captured screen-tile argument, FinalGather and temporal
                // producers. Waiting until indirect execution can leave a
                // whole room using an old lighting contribution.
                | "3e7c51f5a390d0f0"
                | "bad01f53f53248e5"
                | "2dc364df5d3278b8"
                | "940c2635dc1312f4"
                | "3811b0734e389cd6"
                | "34fb51b8a0312e82"
                | "71883e40620a567a"
                | "b2b1ea29bc3987db"
        ) || crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
    })
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let left_out = left_out(&shaders);
        Pending {
            screen,
            scene_input,
            left_out,
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            cache_queued: AtomicBool::new(false),
            urgency_timeout: AtomicU64::new(0),
            requested: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            requested_at: OnceLock::new(),
            #[cfg(feature = "diagnostics")]
            claimed_at: OnceLock::new(),
            #[cfg(feature = "diagnostics")]
            permit_at: OnceLock::new(),
            was_slow: AtomicBool::new(false),
            made: OnceLock::new(),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn second_timeout_frame(&self, frame: u64) -> bool {
        let encoded = frame.saturating_add(1).min(u64::MAX - 1);
        self.urgency_timeout.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |previous| {
            if previous == 0 {
                Some(encoded)
            } else if previous < encoded {
                Some(u64::MAX)
            } else {
                None
            }
        }).is_ok_and(|previous| previous != 0)
    }

    fn request(&self) {
        #[cfg(feature = "diagnostics")]
        if stage_trace() {
            self.requested_at.get_or_init(Instant::now);
        }
        if !self.requested.load(Ordering::Relaxed)
            && !self.requested.swap(true, Ordering::AcqRel)
            && demand_permits()
            && self.queue_state.load(Ordering::Acquire) == MAKING
        {
            // Existing waiters are notified with the budget mutex held.
            // A later entrant reads requested during its first gate check.
            let _held = PIPELINE_BUDGET.state.lock().unwrap_or_else(|e| e.into_inner());
            PIPELINE_BUDGET.changed.notify_all();
        }
    }

    fn make(self: &Arc<Self>) {
        self.make_with(|| {
            #[cfg(feature = "diagnostics")]
            let claimed = stage_trace().then(|| *self.claimed_at.get_or_init(Instant::now));
            // Acquire only inside the once-only initializer. A second
            // caller waiting for this same pipeline must not hold a permit
            // needed by the thread that is actually constructing it.
            let _turn = CommitGate::enter(self);
            let began = Instant::now();
            #[cfg(feature = "diagnostics")]
            if claimed.is_some() {
                self.permit_at.get_or_init(|| began);
            }
            let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
            let compile_elapsed = began.elapsed();
            drop(_turn);
            super::library::note_time(&self.key, compile_elapsed.as_millis() as u64);
            if made.is_some() {
                super::library::note_compile_cost(&self.key, compile_elapsed.as_millis() as u64);
            }
            #[cfg(feature = "diagnostics")]
            if let Some(claimed) = claimed {
                self.log_stages(claimed, began, compile_elapsed, made.is_some());
            }
            made
        });
    }

    #[cfg(feature = "diagnostics")]
    fn stage(&self) -> &'static str {
        if self.made.get().is_some() {
            "finished"
        } else if self.permit_at.get().is_some() {
            "compile"
        } else if self.claimed_at.get().is_some() {
            "permit"
        } else {
            "queued"
        }
    }

    #[cfg(feature = "diagnostics")]
    fn log_stages(&self, claimed: Instant, permit: Instant, compile: Duration, ready: bool) {
        let requested = self.requested_at.get().copied();
        let queue = requested.map(|start| claimed.saturating_duration_since(start));
        let permit_wait = permit.saturating_duration_since(claimed);
        let slow = Duration::from_millis(50);
        if queue.is_some_and(|elapsed| elapsed >= slow) || permit_wait >= slow || compile >= slow {
            tracing::info!(
                key = %self.key,
                requested_before_completion = requested.is_some(),
                requested_after_claim = requested.is_some_and(|start| start > claimed),
                request_to_claim_ms = ?queue.map(|elapsed| elapsed.as_secs_f64() * 1000.0),
                claim_to_permit_ms = permit_wait.as_secs_f64() * 1000.0,
                compile_ms = compile.as_secs_f64() * 1000.0,
                ready,
                "slow pipeline stages"
            );
        }
    }

    fn make_with(&self, build: impl FnOnce() -> Option<HostPipeline>) {
        self.made.get_or_init(|| {
            // A failed translation must complete this queue entry and wake its waiters:
            // a panic left `made` empty for ever and the worker thread gone with it.
            match catch_unwind(AssertUnwindSafe(build)) {
                Ok(pipeline) => pipeline,
                Err(_) => {
                    tracing::warn!(shaders = ?self.shaders, "host pipeline build panicked");
                    None
                }
            }
        });
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// Why a pipeline has no host pipeline (diagnostics): left out on purpose
/// ([`left_out`]), its shaders that do not translate, else "refused" or
/// "being made"; `None` if it has one. (A pipeline left out is never made:
/// it was counted as "being made" in every frame, some 630 indirect
/// ray-tracing resolves a frame in gameplay, while no pipeline was queued.)
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    missing_detail(p).map(|(_, reason)| reason)
}

/// One state observation supplies both the bounded counter and its contextual
/// reason. Do not classify pending work by parsing a human-readable message.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing_detail(p: &Pending) -> Option<(crate::render_health::Event, String)> {
    use crate::render_health::Event;
    if let Some(why) = p.left_out {
        return Some((Event::PipelineIntentionallyOmitted, format!("left out on purpose: {why}")));
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some((Event::PipelineStillPending, "being made".into())),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(Err(_))))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                (Event::PipelineBuildRefused, format!("refused {:?}", p.shaders))
            } else {
                (Event::ShaderTranslationFailed, failed.join(" + "))
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Draws and dispatches (direct and indirect) asked of a pipeline left out on
/// purpose ([`left_out`]), since the last [`take_left_out`].
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);

/// See [`LEFT_OUT`] (for the frame line).
pub(crate) fn take_left_out() -> u64 {
    LEFT_OUT.swap(0, Ordering::Relaxed)
}

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        LEFT_OUT.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        p.request();
        start(p, REQUESTED);
        wait(p, crate::frame::current());
    }
    p.made.get()?.as_ref()
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() {
        return false;
    }
    if p.made.get().is_none() {
        p.request();
    }
    p.make();
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer.
/// `VICTORY_EARLY_LIST=0` delays only the historical list until first use,
/// for diagnosing ordering-sensitive sky/cloud artifacts with a warm cache.
/// Known opening-scene producers retain their priority in either mode.
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    static LIST: OnceLock<bool> = OnceLock::new();
    let list = *LIST.get_or_init(|| std::env::var_os("VICTORY_EARLY_LIST").is_none_or(|v| v != "0"));
    if !p.shaders.is_empty() && (p.scene_input || list && super::library::wanted_early(&p.key)) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        // Prioritize scene producers in the worker queue. At the commit
        // gate they still count as prewarm work until a draw asks for them.
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    }
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Arc<Pending>, frame: u64) {
    let screen = p.screen && screens_first();
    let budget = if screen { screen_budget() } else { wait_budget() };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    #[cfg(feature = "diagnostics")]
    let state_before = p.queue_state.load(Ordering::Relaxed);
    let started = Instant::now();
    if shared && !screen && left >= budget / 2 && urgent_enabled()
        && p.made.get().is_none() && p.queue_state.load(Ordering::Relaxed) == REQUESTED
    {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if queue.prioritize_active_wait(p) {
            AVAILABLE.notify_all();
        }
    }
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut blocked = false;
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        blocked = true;
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let elapsed = started.elapsed();
    WAIT_TOTAL_US.fetch_add(elapsed.as_micros() as u64, Ordering::Relaxed);
    let waited = elapsed.min(left);
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    if blocked {
        super::library::note_stall(&p.key, frame, waited);
    }
    if !shared && blocked && !screen && exhausted_substantial_budget(left, budget, elapsed) && urgent_enabled()
        && p.made.get().is_none() && p.queue_state.load(Ordering::Relaxed) == REQUESTED
        && p.second_timeout_frame(frame)
    {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if queue.promote_urgent(p) {
            AVAILABLE.notify_all();
            drop(queue);
            tracing::info!(frame, key = %p.key, "pipeline promoted after repeated frame timeouts");
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        elapsed.as_micros() as u64,
    );
    #[cfg(feature = "diagnostics")]
    if elapsed >= Duration::from_millis(50) {
        tracing::info!(
            frame, key = %p.key, wait_ms = elapsed.as_secs_f64() * 1000.0,
            budget_ms = left.as_secs_f64() * 1000.0, screen,
            state_before, state_after = p.queue_state.load(Ordering::Relaxed),
            ready = p.made.get().is_some_and(|made| made.is_some()),
            stage = ?stage_trace().then(|| p.stage()),
            "slow requested pipeline wait (state: 1 early, 2 requested, 3 worker claimed)"
        );
    }
}

/// Allow a queued pipeline to earn urgency even if an earlier draw spent
/// some of the same frame's budget. A short remainder does not count.
fn exhausted_substantial_budget(left: Duration, budget: Duration, elapsed: Duration) -> bool {
    left >= budget / 2 && elapsed >= left
}

const NOT_QUEUED: u8 = 0;
static WAIT_TOTAL_US: AtomicU64 = AtomicU64::new(0);

pub(crate) fn wait_total_us() -> u64 {
    WAIT_TOTAL_US.load(Ordering::Relaxed)
}
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

#[cfg(feature = "diagnostics")]
fn stage_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_STAGE_TRACE").is_some_and(|v| v == "1"))
}

fn demand_permits() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_DEMAND_PERMIT").is_none_or(|v| v != "0"))
}

fn urgent_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_URGENT").is_none_or(|v| v != "0"))
}

fn cache_lane_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_CACHE_LANE").is_none_or(|v| v != "0"))
}

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            slow_worker_limit(configured_workers())
        }
    })
}

fn slow_worker_limit(workers: usize) -> usize {
    (workers / 4).max(1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkerKind {
    General,
    Requested,
    Screen,
}

const MAX_URGENT_BURST: u8 = 4;
const MAX_CACHE_QUEUE: usize = 32;

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    requested: VecDeque<Arc<Pending>>,
    /// Requested work that timed out in multiple title frames. A promotion
    /// transfers its existing queue entry and keeps its requested state.
    urgent: VecDeque<Arc<Pending>>,
    urgent_streak: u8,
    /// At most one worker reads verified library entries. It cannot compile.
    cached: VecDeque<Arc<Pending>>,
    cached_streak: u8,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            requested: VecDeque::new(),
            urgent: VecDeque::new(),
            urgent_streak: 0,
            cached: VecDeque::new(),
            cached_streak: 0,
        }
    }

    fn push_with_cache(&mut self, p: &Arc<Pending>, priority: u8, candidate: bool) -> Option<bool> {
        let previous = p.queue_state.load(Ordering::Relaxed);
        if previous >= priority {
            return None;
        }
        if p.cache_queued.load(Ordering::Relaxed) {
            p.queue_state.store(priority, Ordering::Relaxed);
            return Some(false);
        }
        if candidate && previous == NOT_QUEUED && self.cached.len() < MAX_CACHE_QUEUE {
            p.cache_queued.store(true, Ordering::Relaxed);
            p.queue_state.store(priority, Ordering::Relaxed);
            self.cached.push_back(p.clone());
            return Some(true);
        }
        self.push(p, priority)
    }

    fn pop_cached(&mut self) -> Option<Arc<Pending>> {
        let early = self.cached.iter().position(|p| p.queue_state.load(Ordering::Relaxed) == EARLY);
        let requested = self.cached.iter().position(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED);
        let index = if self.cached_streak >= MAX_URGENT_BURST {
            early.or(requested)
        } else {
            requested.or(early)
        }?;
        let p = self.cached.remove(index)?;
        self.cached_streak = if Some(index) == requested && early.is_some() {
            self.cached_streak.saturating_add(1)
        } else { 0 };
        p.cache_queued.store(false, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        if stage_trace() {
            p.claimed_at.get_or_init(Instant::now);
        }
        p.queue_state.store(MAKING, Ordering::Release);
        Some(p)
    }

    fn retry_cached(&mut self, p: &Arc<Pending>) {
        // The pipeline was claimed under this queue lock, so a request
        // received during the probe could only set `requested`, not enqueue.
        p.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
        let priority = if p.requested.load(Ordering::Acquire) { REQUESTED } else { EARLY };
        let _ = self.push(p, priority);
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self, kind: WorkerKind, slow_limit: usize) -> Option<Arc<Pending>> {
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut p = self.screen.pop_front();
        if p.is_none() && kind != WorkerKind::Screen {
            p = self.pop_requested();
        }
        if p.is_none() && kind == WorkerKind::General {
            p = unclaimed(&mut self.early);
            if p.is_none() && self.slow_now < slow_limit {
                p = unclaimed(&mut self.slow);
                if let Some(p) = &p {
                    p.was_slow.store(true, Ordering::Relaxed);
                    self.slow_now += 1;
                }
            }
        }
        let p = p?;
        #[cfg(feature = "diagnostics")]
        if stage_trace() {
            p.claimed_at.get_or_init(Instant::now);
        }
        p.queue_state.store(MAKING, Ordering::Release);
        Some(p)
    }

    fn promote_urgent(&mut self, p: &Arc<Pending>) -> bool {
        let Some(index) = self.requested.iter().position(|waiting| Arc::ptr_eq(waiting, p)) else {
            // It is already urgent, has been claimed, or belongs to the screen queue.
            return false;
        };
        self.urgent.push_back(self.requested.remove(index).expect("selected a requested pipeline"));
        true
    }

    /// The recorder holding most of the shared wait budget is waiting now.
    /// Move its queue entry ahead of old timeouts without adding a job or
    /// skipping the normal urgent burst limit.
    fn prioritize_active_wait(&mut self, p: &Arc<Pending>) -> bool {
        let entry = if let Some(index) = self.urgent.iter().position(|waiting| Arc::ptr_eq(waiting, p)) {
            if index == 0 {
                return false;
            }
            self.urgent.remove(index)
        } else {
            let Some(index) = self.requested.iter().position(|waiting| Arc::ptr_eq(waiting, p)) else {
                return false;
            };
            self.requested.remove(index)
        };
        self.urgent.push_front(entry.expect("selected a requested pipeline"));
        true
    }

    fn pop_requested(&mut self) -> Option<Arc<Pending>> {
        if (self.requested.is_empty() || self.urgent_streak < MAX_URGENT_BURST)
            && let Some(p) = self.urgent.pop_front()
        {
            if self.requested.is_empty() {
                self.urgent_streak = 0;
            } else {
                self.urgent_streak += 1;
            }
            return Some(p);
        }
        self.urgent_streak = 0;
        self.requested.pop_front()
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();
static CACHE_WORKER: AtomicBool = AtomicBool::new(false);

/// Queue or promote a pipeline. Queue changes and worker claims happen
/// under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let candidate = CACHE_WORKER.load(Ordering::Relaxed) && !p.screen
        && super::library::prepared_keys().contains(&p.key);
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push_with_cache(p, priority, candidate) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(kind: WorkerKind) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop(kind, slow_limit()) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

fn cached_work() {
    loop {
        let p = {
            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(p) = queue.pop_cached() { break p; }
                queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        let cached = if p.made.get().is_none() {
            catch_unwind(AssertUnwindSafe(|| HostPipeline::load_cached(&p.shaders, p.graphics.as_deref())))
                .ok().flatten()
        } else { None };
        if let Some(pipeline) = cached {
            p.make_with(|| Some(pipeline));
            #[cfg(feature = "diagnostics")]
            tracing::info!(key = %p.key, "pipeline activated on the cached worker");
            complete_work(&p, false);
            continue;
        }
        if p.made.get().is_some() {
            complete_work(&p, false);
            continue;
        }
        // Keep the same outstanding-work reference. A native cache miss
        // never marks the pipeline refused or starts a compile in this lane.
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.retry_cached(&p);
        AVAILABLE.notify_all();
    }
}

fn complete_work(p: &Pending, save: bool) {
    if p.was_slow.load(Ordering::Relaxed) {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.slow_now -= 1;
        AVAILABLE.notify_all();
    }
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        drained(save);
    } else if save {
        super::library::save(false);
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
#[cfg(test)]
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Both the workers and their speculative slow-work cap must use the same
/// count. Using the CPU's unrestricted default for the cap let two configured
/// workers both enter long prewarm compiles, leaving no worker for a draw.
fn configured_workers() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| worker_count_for(
        std::env::var("VICTORY_PIPELINE_WORKERS").ok().and_then(|v| v.trim().parse().ok()),
        std::thread::available_parallelism().map_or(2, |n| n.get()),
        crate::residency::limited_host_ram(),
    ))
}

/// Starts the workers ([`configured_workers`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = configured_workers();
        // Keep one existing worker available for a draw whose pipeline is
        // still queued, even when the others have entered driver compiles.
        // This costs speculative throughput, so test it on matched scenes.
        let reserve_requested = workers >= 2
            && std::env::var_os("VICTORY_PIPELINE_REQUEST_WORKER").is_some_and(|v| v == "1");
        tracing::info!(workers, reserve_requested, slow_prewarm_limit = slow_limit(), demand_permits = demand_permits(), urgent = urgent_enabled(), "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        for i in 0..workers + screens {
            let kind = if i >= workers {
                WorkerKind::Screen
            } else if reserve_requested && i + 1 == workers && running {
                WorkerKind::Requested
            } else {
                WorkerKind::General
            };
            let spawned = std::thread::Builder::new()
                .name(format!("victory-pipelines-{i}"))
                .spawn(move || {
                    // Below the title's own threads (loading, recording),
                    // and the streaming one, which is below normal itself
                    // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
                    let lowest = kind == WorkerKind::General
                        && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
                    // SAFETY: a plain call on our own thread.
                    unsafe {
                        use windows::Win32::System::Threading::*;
                        let priority = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
                        let _ = SetThreadPriority(GetCurrentThread(), priority);
                    }
                    loop {
                        let p = next(kind);
                        p.make();
                        complete_work(&p, true);
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "no pipeline worker");
            } else if kind == WorkerKind::General {
                running = true;
            }
        }
        if running && cache_lane_enabled() && !super::library::prepared_keys().is_empty() {
            match std::thread::Builder::new().name("coastline-cached-pipelines".into()).spawn(cached_work) {
                Ok(_) => CACHE_WORKER.store(true, Ordering::Relaxed),
                Err(error) => tracing::warn!(%error, "cached pipeline worker could not start"),
            }
        }
        running
    })
}

/// How many pipeline workers may run the driver's compiler at once for the
/// system's commit left (bytes): every worker above 6 GiB, two from there,
/// one under 3 GiB. Each compile holds the driver's compiler memory; on a
/// PC with 32 GB of RAM and an 8 GB card, a dozen of them at once while a
/// title loads its first scene took the system's commit to its limit and
/// the title's next allocation failed (access violation, 4 GB of commit
/// left at the last memory line). `VICTORY_PIPELINE_COMMIT_GATE=0`: none.
fn compiles_allowed(commit_left: u64) -> usize {
    const GIB: u64 = 1 << 30;
    match commit_left {
        n if n >= 6 * GIB => usize::MAX,
        n if n >= 3 * GIB => 2,
        _ => 1,
    }
}

/// The system's commit left (bytes), `None` if Windows does not say.
#[cfg(windows)]
fn commit_left() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data; zero is a valid value.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a plain query into our own struct.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullAvailPageFile)
}

/// Shared by every real pipeline initialization, including direct builds.
/// Waiters hold neither the pipeline queue nor a compile permit. Timed
/// rechecks allow other processes freeing commit to increase concurrency.
struct CompileBudget {
    state: Mutex<CompileState>,
    changed: Condvar,
}

/// Dispatch in arrival order within each class. This bound prevents a steady
/// flow of requested draws from starving a speculative job that is already
/// claimed and waiting here.
const MAX_DEMAND_BURST: u8 = 4;

struct CompileState {
    active: usize,
    waiting: VecDeque<Arc<Pending>>,
    demand_streak: u8,
}

impl CompileState {
    fn next_waiter(&self) -> Option<usize> {
        let oldest_demand = self.waiting.iter().position(|p| p.requested.load(Ordering::Acquire));
        if self.demand_streak >= MAX_DEMAND_BURST {
            if let Some(speculative) = self.waiting.iter().position(|p| !p.requested.load(Ordering::Acquire)) {
                return Some(speculative);
            }
        }
        oldest_demand.or_else(|| (!self.waiting.is_empty()).then_some(0))
    }

    fn admit(&mut self, index: usize) {
        let p = self.waiting.remove(index).expect("selected a compiler waiter");
        let demand = p.requested.load(Ordering::Acquire);
        let speculative_waiting = self.waiting.iter().any(|p| !p.requested.load(Ordering::Acquire));
        if demand && speculative_waiting {
            self.demand_streak = self.demand_streak.saturating_add(1);
        } else {
            self.demand_streak = 0;
        }
    }
}

impl CompileBudget {
    const fn new() -> Self {
        Self {
            state: Mutex::new(CompileState { active: 0, waiting: VecDeque::new(), demand_streak: 0 }),
            changed: Condvar::new(),
        }
    }

    fn enter(
        &self,
        priority: Option<&Arc<Pending>>,
        mut allowed: impl FnMut() -> usize,
        mut waiting: impl FnMut(usize),
    ) -> CommitGate<'_> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut waited = false;
        loop {
            // Even with no available commit, let one compile make progress.
            // This is concurrency control, not an allocation guarantee.
            let limit = allowed().max(1);
            let next = priority.and_then(|_| state.next_waiter());
            if state.active < limit {
                let eligible = next.is_none_or(|index| priority.is_some_and(|p| Arc::ptr_eq(p, &state.waiting[index])));
                if eligible {
                    if let Some(index) = next {
                        state.admit(index);
                    }
                    state.active += 1;
                    if state.active < limit && !state.waiting.is_empty() {
                        self.changed.notify_all();
                    }
                    return CommitGate { budget: self };
                }
            }
            if !waited {
                waited = true;
                if state.active >= limit {
                    waiting(limit);
                }
                if let Some(p) = priority {
                    state.waiting.push_back(Arc::clone(p));
                    // Joining the line can make us the next eligible waiter
                    // when headroom is already free.
                    continue;
                }
            }
            state = self.changed.wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

pub(super) fn with_warm_worker<T>(work: impl FnOnce() -> T) -> T {
    static OFFLINE: CompileBudget = CompileBudget::new();
    let _permit = OFFLINE.enter(None, || commit_left().map_or(1, compiles_allowed), |_| {});
    work()
}

pub(super) fn keep_warm_worker() -> bool {
    retain_warm_worker(commit_left(), crate::residency::process_commit())
}

fn retain_warm_worker(system_commit: Option<u64>, own_commit: Option<usize>) -> bool {
    const PRIVATE_LIMIT: usize = 3_584 << 20;
    system_commit.is_some_and(|bytes| compiles_allowed(bytes) > 1)
        && own_commit.is_some_and(|bytes| bytes < PRIVATE_LIMIT)
}

/// A compiler permit, released on success, refusal, or unwinding. It is
/// acquired inside `Pending::make_with`'s once-only initializer and dropped
/// before that initializer returns or its panic is converted to refusal.
struct CommitGate<'a> {
    budget: &'a CompileBudget,
}

/// Compiles that waited for commit since the start.
static COMMIT_WAITS: AtomicU64 = AtomicU64::new(0);
static PIPELINE_BUDGET: CompileBudget = CompileBudget::new();

impl CommitGate<'static> {
    fn enter(pipeline: &Arc<Pending>) -> Self {
        static ON: OnceLock<bool> = OnceLock::new();
        let enabled = *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_COMMIT_GATE").is_none_or(|v| v != "0"));
        PIPELINE_BUDGET.enter(
            (enabled && demand_permits()).then_some(pipeline),
            || if enabled { commit_left().map_or(usize::MAX, compiles_allowed) } else { usize::MAX },
            |allowed| {
                if COMMIT_WAITS.fetch_add(1, Ordering::Relaxed).wrapping_add(1).is_power_of_two() {
                    tracing::warn!(
                        commit_left_mib = commit_left().unwrap_or(0) >> 20,
                        allowed,
                        "pipeline workers held back: the system's commit is short (VICTORY_PIPELINE_COMMIT_GATE=0 turns it off)"
                    );
                }
            },
        )
    }
}

impl Drop for CommitGate<'_> {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(state.active > 0);
        state.active -= 1;
        drop(state);
        self.budget.changed.notify_all();
    }
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained(save: bool) {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    if save {
        super::library::save(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_warm_retains_workers_only_with_commit_headroom() {
        let gib = 1u64 << 30;
        assert!(retain_warm_worker(Some(3 * gib), Some(3_583 << 20)));
        assert!(!retain_warm_worker(Some(3 * gib - 1), Some(1 << 20)));
        assert!(!retain_warm_worker(Some(12 * gib), Some(3_584 << 20)));
        assert!(!retain_warm_worker(None, Some(1 << 20)));
        assert!(!retain_warm_worker(Some(12 * gib), None));
    }

    #[test]
    fn compiles_are_held_back_when_commit_is_short() {
        const GIB: u64 = 1 << 30;
        assert_eq!(compiles_allowed(16 * GIB), usize::MAX);
        assert_eq!(compiles_allowed(6 * GIB), usize::MAX);
        assert_eq!(compiles_allowed(6 * GIB - 1), 2);
        assert_eq!(compiles_allowed(4 * GIB), 2);
        assert_eq!(compiles_allowed(3 * GIB), 2);
        assert_eq!(compiles_allowed(3 * GIB - 1), 1);
        assert_eq!(compiles_allowed(2 * GIB), 1);
        assert_eq!(compiles_allowed(0), 1);
    }

    #[test]
    fn commit_gate_blocks_at_capacity_and_wakes_after_release() {
        use std::sync::mpsc;
        for capacity in [1, 2] {
            let budget = CompileBudget::new();
            let mut held: Vec<_> = (0..capacity).map(|_| budget.enter(None, || capacity, |_| panic!("free slot blocked"))).collect();
            std::thread::scope(|scope| {
                let (waiting_tx, waiting_rx) = mpsc::channel();
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let budget = &budget;
                let worker = scope.spawn(move || {
                    let _permit = budget.enter(None, || capacity, |_| { waiting_tx.send(()).unwrap(); });
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(3)).expect("release admitted compiler");
                });
                let waited = waiting_rx.recv_timeout(Duration::from_secs(3));
                let entered_early = entered_rx.try_recv().is_ok();
                // Always release the worker before assertions, including on
                // the failure path, so a broken fixture cannot strand it.
                drop(held.pop());
                let resumed = entered_early || entered_rx.recv_timeout(Duration::from_secs(3)).is_ok();
                let active = budget.state.lock().unwrap().active;
                let _ = release_tx.send(());
                let joined = worker.join();
                assert!(waited.is_ok(), "the extra compiler did not wait at capacity {capacity}");
                assert!(!entered_early, "too many compilers were admitted at capacity {capacity}");
                assert!(resumed, "a free slot did not wake the waiting compiler");
                assert_eq!(active, capacity);
                joined.expect("waiting compiler completed");
            });
            drop(held);
            assert_eq!(budget.state.lock().unwrap().active, 0);
        }
    }

    #[test]
    fn commit_gate_rechecks_headroom_without_an_existing_compile_finishing() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::mpsc;
        let budget = CompileBudget::new();
        let limit = AtomicUsize::new(1);
        let held = budget.enter(None, || 1, |_| panic!("first compiler blocked"));
        std::thread::scope(|scope| {
            let (waiting_tx, waiting_rx) = mpsc::channel();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let (budget, limit) = (&budget, &limit);
            let worker = scope.spawn(move || {
                let _permit = budget.enter(None, || limit.load(Ordering::Acquire), |_| { waiting_tx.send(()).unwrap(); });
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(3)).expect("release newly admitted compiler");
            });
            let waited = waiting_rx.recv_timeout(Duration::from_secs(3));
            // Another application frees commit: no permit drops and no
            // condition-variable signal accompanies this larger allowance.
            limit.store(2, Ordering::Release);
            let resumed = entered_rx.recv_timeout(Duration::from_secs(3));
            let active = budget.state.lock().unwrap().active;
            let _ = release_tx.send(());
            let joined = worker.join();
            assert!(waited.is_ok());
            assert!(resumed.is_ok(), "the headroom increase was not rechecked");
            assert_eq!(active, 2, "the original compiler must still own its permit");
            joined.expect("headroom waiter completed");
        });
        drop(held);
        assert_eq!(budget.state.lock().unwrap().active, 0);
    }

    #[test]
    fn commit_gate_releases_permits_after_refusal_and_caught_build_panics() {
        let budget = CompileBudget::new();
        for panics in [false, true] {
            let pipeline = Pending::new(Vec::new(), None);
            pipeline.make_with(|| {
                let _permit = budget.enter(None, || 1, |_| panic!("previous build leaked its permit"));
                if panics { panic!("synthetic driver compiler failure"); }
                None
            });
            assert!(matches!(pipeline.made.get(), Some(None)));
            assert_eq!(budget.state.lock().unwrap().active, 0, "a completed refusal retained compiler capacity");
            let next = budget.enter(None, || 1, |_| panic!("failed build blocked the next compiler"));
            assert_eq!(budget.state.lock().unwrap().active, 1);
            drop(next);
        }
    }

    #[test]
    fn commit_gate_admits_requested_before_waiting_speculative_work() {
        use std::sync::mpsc;
        let budget = CompileBudget::new();
        let held = budget.enter(None, || 1, |_| panic!("first compiler blocked"));
        let speculative = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        std::thread::scope(|scope| {
            let (waiting_tx, waiting_rx) = mpsc::channel();
            let (entered_tx, entered_rx) = mpsc::channel();
            let spawn = |p: Arc<Pending>, label| {
                let (waiting_tx, entered_tx, budget) = (waiting_tx.clone(), entered_tx.clone(), &budget);
                scope.spawn(move || {
                    let _permit = budget.enter(Some(&p), || 1, |_| { waiting_tx.send(label).unwrap(); });
                    entered_tx.send(label).unwrap();
                });
            };
            spawn(speculative.clone(), "speculative");
            let first_wait = waiting_rx.recv_timeout(Duration::from_secs(3));
            spawn(promoted.clone(), "promoted");
            let second_wait = waiting_rx.recv_timeout(Duration::from_secs(3));
            let entered_early = entered_rx.try_recv().is_ok();
            promoted.requested.store(true, Ordering::Release);
            drop(held);
            assert_eq!(first_wait, Ok("speculative"));
            assert_eq!(second_wait, Ok("promoted"));
            assert!(!entered_early, "extra compile exceeded capacity");
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(3)), Ok("promoted"));
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(3)), Ok("speculative"));
        });
        let state = budget.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert!(state.waiting.is_empty());
    }

    #[test]
    fn commit_gate_keeps_fifo_and_bounds_the_requested_burst() {
        let budget = CompileBudget::new();
        let mut state = budget.state.lock().unwrap();
        let speculative = Arc::new(Pending::new(Vec::new(), None));
        state.waiting.push_back(speculative.clone());
        let requested: Vec<_> = (0..=MAX_DEMAND_BURST).map(|_| {
            let p = Arc::new(Pending::new(Vec::new(), None));
            p.requested.store(true, Ordering::Relaxed);
            state.waiting.push_back(p.clone());
            p
        }).collect();

        for expected in &requested[..usize::from(MAX_DEMAND_BURST)] {
            let next = state.next_waiter().unwrap();
            assert!(Arc::ptr_eq(&state.waiting[next], expected));
            state.admit(next);
        }
        let next = state.next_waiter().unwrap();
        assert!(Arc::ptr_eq(&state.waiting[next], &speculative));
        state.admit(next);
        assert_eq!(state.demand_streak, 0);
        assert!(Arc::ptr_eq(&state.waiting[state.next_waiter().unwrap()], requested.last().unwrap()));
    }

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A panic inside a build must not take the worker thread with it, nor
    /// leave the queue entry open for ever.
    #[test]
    fn a_panicking_pipeline_is_refused_and_the_worker_continues() {
        let bad = Arc::new(Pending::new(Vec::new(), None));
        let good = Arc::new(Pending::new(Vec::new(), None));
        let failed = bad.clone();
        let next = good.clone();
        let worker = std::thread::spawn(move || {
            failed.make_with(|| panic!("synthetic pipeline build panic"));
            next.make_with(|| None);
        });

        worker.join().expect("the pipeline worker should survive");
        assert!(matches!(bad.made.get(), Some(None)));
        assert!(matches!(good.made.get(), Some(None)));

        bad.make_with(|| panic!("the refused pipeline should stay complete"));
        assert!(matches!(bad.made.get(), Some(None)));
    }

    /// A pipeline left out on purpose (a ray-tracing resolve without the structure builder)
    /// is never queued, so never made: it is counted as left out, and named so, not as
    /// "being made" (some 630 indirect dispatches a frame were, in every gameplay frame).
    #[test]
    fn pipelines_left_out_are_counted_and_never_queued() {
        let mut p = Pending::new(Vec::new(), None);
        p.left_out = Some("shades ray-tracing hits without BVH, left out");
        let p = Arc::new(p);
        let before = LEFT_OUT.load(Ordering::Relaxed);
        assert!(ready(&p).is_none());
        assert!(ready(&p).is_none());
        assert!(!now(&p));
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        assert!(p.made.get().is_none());
        assert!(LEFT_OUT.load(Ordering::Relaxed) >= before + 2);
        #[cfg(feature = "diagnostics")]
        assert_eq!(
            missing(&p).as_deref(),
            Some("left out on purpose: shades ray-tracing hits without BVH, left out")
        );
        #[cfg(feature = "diagnostics")]
        assert_eq!(missing_detail(&p).unwrap().0, crate::render_health::Event::PipelineIntentionallyOmitted);
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn health_reason_distinguishes_pending_from_completed_refusal() {
        let p = Pending::new(Vec::new(), None);
        assert_eq!(missing_detail(&p).unwrap().0, crate::render_health::Event::PipelineStillPending);
        p.make_with(|| None);
        assert_eq!(missing_detail(&p).unwrap().0, crate::render_health::Event::PipelineBuildRefused);
        assert!(missing(&p).unwrap().starts_with("refused "));
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &earlier));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
    }

    #[test]
    fn urgent_request_uses_two_distinct_timeout_frames_and_claims_once() {
        let hot = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();
        let ordinary: Vec<_> = (0..100).map(|_| Arc::new(Pending::new(Vec::new(), None))).collect();
        for p in &ordinary {
            assert_eq!(queue.push_as(p, REQUESTED, false), Some(true));
        }
        assert_eq!(queue.push_as(&hot, REQUESTED, false), Some(true));
        assert!(!hot.second_timeout_frame(10));
        assert!(!hot.second_timeout_frame(10));
        assert!(!hot.second_timeout_frame(9));
        assert!(hot.second_timeout_frame(11));
        assert!(queue.promote_urgent(&hot));
        assert!(!hot.second_timeout_frame(12));
        assert!(!queue.promote_urgent(&hot));
        assert_eq!(queue.push_as(&hot, REQUESTED, false), None);
        assert!(queue.pop(WorkerKind::Screen, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &hot));
        assert!(!queue.promote_urgent(&hot));
        for p in &ordinary {
            assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), p));
        }
        assert!(queue.pop(WorkerKind::General, 1).is_none());
    }

    #[test]
    fn urgent_promotion_counts_a_substantial_shared_budget_timeout() {
        let budget = Duration::from_millis(500);
        let left = Duration::from_millis(438);
        // The Snake replay recorded this unclaimed wait after an earlier
        // draw had already used 62 ms of the same frame.
        assert!(exhausted_substantial_budget(left, budget, Duration::from_millis(439)));
        assert!(!exhausted_substantial_budget(left, budget, Duration::from_millis(437)));
        assert!(!exhausted_substantial_budget(Duration::from_millis(249), budget, budget));
    }

    #[test]
    fn active_recording_wait_overtakes_old_urgency_without_duplicating_work() {
        let mut queue = Queue::new();
        let ordinary = Arc::new(Pending::new(Vec::new(), None));
        let old_timeout = Arc::new(Pending::new(Vec::new(), None));
        let active = Arc::new(Pending::new(Vec::new(), None));
        for pipeline in [&ordinary, &old_timeout, &active] {
            queue.push_as(pipeline, REQUESTED, false);
        }
        assert!(queue.promote_urgent(&old_timeout));
        assert!(queue.prioritize_active_wait(&active));
        assert!(queue.prioritize_active_wait(&old_timeout));
        assert!(queue.prioritize_active_wait(&active));
        assert!(!queue.prioritize_active_wait(&active));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &active));
        assert!(!queue.prioritize_active_wait(&active));

        queue.urgent_streak = MAX_URGENT_BURST;
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &ordinary));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &old_timeout));
        assert!(queue.pop(WorkerKind::Requested, 1).is_none());
    }

    #[test]
    fn cached_request_recovers_from_a_miss_without_an_extra_queue_entry() {
        let cached = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();
        assert_eq!(queue.push_with_cache(&cached, EARLY, true), Some(true));
        assert_eq!(queue.push_with_cache(&cached, REQUESTED, true), Some(false));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop_cached().unwrap(), &cached));
        assert!(queue.pop_cached().is_none());
        assert!(!cached.cache_queued.load(Ordering::Relaxed));
        cached.requested.store(true, Ordering::Release);
        queue.retry_cached(&cached);
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &cached));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
        assert!(queue.pop_cached().is_none());
    }

    #[test]
    fn urgent_requests_preserve_screen_priority_and_bound_the_burst() {
        let mut queue = Queue::new();
        let older = Arc::new(Pending::new(Vec::new(), None));
        let newer = Arc::new(Pending::new(Vec::new(), None));
        queue.push_as(&older, REQUESTED, false);
        queue.push_as(&newer, REQUESTED, false);
        let hot: Vec<_> = (0..=MAX_URGENT_BURST).map(|_| Arc::new(Pending::new(Vec::new(), None))).collect();
        for p in &hot {
            queue.push_as(p, REQUESTED, false);
            assert!(queue.promote_urgent(p));
        }
        let screen = Arc::new(Pending::new(Vec::new(), None));
        screen.queue_state.store(REQUESTED, Ordering::Relaxed);
        queue.screen.push_back(Arc::clone(&screen));
        assert!(!queue.promote_urgent(&screen));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &screen));
        for p in &hot[..usize::from(MAX_URGENT_BURST)] {
            assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), p));
        }
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &older));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), hot.last().unwrap()));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &newer));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
    }

    #[test]
    fn requested_worker_ignores_speculative_work_until_a_draw_promotes_it() {
        let normal = Arc::new(Pending::new(Vec::new(), None));
        let slow = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();
        queue.push_as(&normal, EARLY, false);
        queue.push_as(&slow, EARLY, true);
        assert!(queue.pop(WorkerKind::Requested, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &normal));
        assert_eq!(queue.push_as(&slow, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Requested, 1).unwrap(), &slow));
        assert!(!slow.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &long));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &longer));
        assert!(queue.pop(WorkerKind::General, 1).is_none());
    }

    #[test]
    fn limited_worker_pool_keeps_a_worker_for_requested_pipelines() {
        let actual = worker_count_for(Some(2), 24, true);
        let limit = slow_worker_limit(actual);
        assert_eq!(limit, 1);
        assert_eq!(slow_worker_limit(worker_count_for(None, 24, true)), 2);
        assert_eq!(slow_worker_limit(worker_count_for(None, 24, false)), 4);
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, another_long, draw) = (new(), new(), new());
        let mut queue = Queue::new();
        queue.push_as(&long, EARLY, true);
        queue.push_as(&another_long, EARLY, true);
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, limit).unwrap(), &long));
        // The second worker must remain available rather than entering another
        // slow speculative compile before the draw has even been recorded.
        assert!(queue.pop(WorkerKind::General, limit).is_none());
        queue.push_as(&draw, REQUESTED, true);
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, limit).unwrap(), &draw));
        assert!(!draw.was_slow.load(Ordering::Relaxed));
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::Screen, 1).unwrap(), &screen));
        assert!(queue.pop(WorkerKind::Screen, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(WorkerKind::General, 1).unwrap(), &world));
    }
}

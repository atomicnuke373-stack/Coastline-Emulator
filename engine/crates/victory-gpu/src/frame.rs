//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Ours is a clock started by the first interval set, ticking
//! once per interval; the token is the frame number. Each event kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
//!
//! `VICTORY_FRAME_INTERVAL_MS=<ms>` ticks at that interval whatever the
//! title sets (16.667: 60 a second; 0: no wait at all, every wait ends at
//! once); unset, the title's interval as before. The loader gives the title
//! the matching frame rate too (`victory_loader::frame_rate`), as the title
//! would otherwise keep to its 30 with a limiter of its own.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);

/// `VICTORY_FRAME_INTERVAL_MS`: the interval asked for in place of the
/// title's (zero: no wait). Read once.
fn asked() -> Option<Duration> {
    static ASKED: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| {
        let spec = std::env::var("VICTORY_FRAME_INTERVAL_MS").ok()?;
        let ms = parse_ms(&spec);
        match ms {
            Some(d) => tracing::info!(interval = ?d, "frame interval of ours in place of the title's (VICTORY_FRAME_INTERVAL_MS)"),
            None => tracing::warn!(spec, "VICTORY_FRAME_INTERVAL_MS: expected milliseconds from 0 to 1000; the title's interval kept"),
        }
        ms
    })
}

/// `16.667` → 16,667 us; 0 → zero; negative, more than a second or not a
/// number → `None`.
fn parse_ms(spec: &str) -> Option<Duration> {
    let ms = spec.trim().parse::<f64>().ok().filter(|ms| ms.is_finite() && (0.0..=1000.0).contains(ms))?;
    Some(Duration::from_nanos((ms * 1e6).round() as u64))
}

struct Clock {
    start: Instant,
    interval: Duration,
    first: u64,
    last: [u64; 3],
}

impl Clock {
    fn at(&self, tick: u64) -> Instant {
        let nanos = u128::from(tick - self.first) * self.interval.as_nanos();
        self.start + Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
    }

    fn elapsed_tick(&self, now: Instant) -> u64 {
        if self.interval.is_zero() {
            return self.first.max(*self.last.iter().max().unwrap());
        }
        self.first + (now.duration_since(self.start).as_nanos() / self.interval.as_nanos()) as u64
    }
}

struct Pacer {
    clock: Mutex<Option<Clock>>,
    changed: std::sync::Condvar,
}

impl Pacer {
    const fn new() -> Self {
        Self { clock: Mutex::new(None), changed: std::sync::Condvar::new() }
    }

    fn interval(&self, interval: Duration) -> bool {
        let mut clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if clock.as_ref().is_some_and(|c| c.interval == interval) {
            return false;
        }
        let first = clock.as_ref().map_or(0, |c| c.elapsed_tick(now).max(*c.last.iter().max().unwrap()));
        *clock = Some(Clock { start: now, interval, first, last: [first; 3] });
        self.changed.notify_all();
        true
    }

    /// Only a caller holding the clock can consume a tick. A sleeping caller
    /// rechecks both the clock generation and the other consumers on waking.
    fn wait(&self, kind: u32, deadline: Instant, paced: bool, sleep_late: bool) -> (HRESULT, u64) {
        let mut locked = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let mut armed: Option<(Instant, u64, Instant)> = None;
        loop {
            let now = Instant::now();
            let c = locked.get_or_insert_with(|| Clock { start: now, interval: asked().or_else(interval_override).unwrap_or(SIXTIETH), first: 0, last: [0; 3] });
            let i = (kind as usize).min(c.last.len() - 1);
            if c.interval.is_zero() {
                c.last[i] += 1;
                return (S_OK, c.last[i]);
            }
            if let Some((epoch, tick, at)) = armed
                && epoch == c.start && tick > c.last[i] && at <= deadline && at <= now {
                c.last[i] = tick;
                return (S_OK, tick);
            }
            let elapsed = c.elapsed_tick(now);
            let tick = c.last[i].max(elapsed) + 1;
            let at = c.at(tick);
            // A blocking caller can take the newest missed tick at once.
            // Short polls retain the title's existing timeout/token behavior.
            if !sleep_late && at <= deadline && elapsed > c.last[i] {
                c.last[i] = elapsed;
                return (S_OK, elapsed);
            }
            if !paced && at <= deadline {
                c.last[i] = tick;
                return (S_OK, tick);
            }
            if !paced || now >= deadline {
                return (TIMEOUT, tick);
            }
            armed = Some((c.start, tick, at));
            let delay = at.min(deadline).saturating_duration_since(now);
            (locked, _) = self.changed.wait_timeout(locked, delay).unwrap_or_else(|e| e.into_inner());
        }
    }
}

static PACER: Pacer = Pacer::new();
static FRAME: AtomicU64 = AtomicU64::new(0);
static WAIT_TOTAL_US: AtomicU64 = AtomicU64::new(0);

/// Cumulative elapsed time across guest frame waits; callers can overlap.
pub(crate) fn wait_total_us() -> u64 {
    WAIT_TOTAL_US.load(Ordering::Relaxed)
}

/// `VICTORY_FRAME_INTERVAL_US=<n>`: frames begin every `n` microseconds
/// whatever interval the title sets (16667: 60 a second, 8333: 120, 1000:
/// as fast as frames are made). The title sets 33,333 us (30 a second)
/// against the 60 Hz mode it is offered; it times its own frames with the
/// performance counter, so a shorter interval is a higher frame rate, not a
/// faster game. Values outside 1,000..=1,000,000 are ignored.
fn interval_override() -> Option<Duration> {
    static OVERRIDE: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        let us = std::env::var("VICTORY_FRAME_INTERVAL_US").ok()?.trim().parse::<u64>().ok()?;
        let interval = (1_000..=1_000_000).contains(&us).then(|| Duration::from_micros(us));
        match interval {
            Some(interval) => tracing::info!(?interval, "VICTORY_FRAME_INTERVAL_US: frame interval overridden"),
            None => tracing::warn!(us, "VICTORY_FRAME_INTERVAL_US outside 1000..=1000000: ignored"),
        }
        interval
    })
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    period: u32,
    flags: u32,
) -> HRESULT {
    let asked_by_title = match length {
        0 => SIXTIETH,
        us => Duration::from_micros(u64::from(us)),
    };
    // VICTORY_FRAME_INTERVAL_MS (with the title's own rate patched to match)
    // first, then VICTORY_FRAME_INTERVAL_US (our clock alone).
    let interval = asked().or_else(interval_override).unwrap_or(asked_by_title);
    tracing::info!(?interval, title = ?asked_by_title, period, flags, "frame interval");
    PACER.interval(interval);
    S_OK
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Frames begun so far (frame waits that ended).
pub(crate) fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// For tests of what is done once a frame.
#[cfg(test)]
pub(crate) fn test_advance() {
    FRAME.fetch_add(1, Ordering::Relaxed);
}

/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Ticks are absolute (start plus whole intervals), so
/// lateness never accumulates.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    let origin = kind == ORIGIN;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(u64::from(timeout_ms));
    static SLEEP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let sleep_late = *SLEEP.get_or_init(|| std::env::var_os("VICTORY_LATE_WAITS").is_some_and(|v| v == "1"));
    let _called = crate::timeline::span("the title's frame wait");
    let (hr, _tick) = PACER.wait(kind, deadline, true, sleep_late);
    let waited_us = started.elapsed().as_micros() as u64;
    WAIT_TOTAL_US.fetch_add(waited_us, Ordering::Relaxed);
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, waited_us);
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if origin && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        pace::begun();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::debug!(
        kind,
        timeout_ms,
        flags,
        hr,
        tick = _tick,
        wait_us = waited_us,
        frame = current(),
        "frame wait"
    );
    hr
}

/// How even the frames are (`VICTORY_TIMER_LOG=1`): the times between frame
/// beginnings, logged every 5 s by bands, with the pairs of a short frame
/// next to a long one (a 16/33 alternation shows as many of them).
mod pace {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Upper edges of the bands, in milliseconds (the last band is open).
    const BANDS: [f64; 6] = [12.0, 20.0, 28.0, 38.0, 55.0, 70.0];

    struct Stats {
        since: Instant,
        last: Option<Instant>,
        last_ms: f64,
        bands: [u32; 7],
        sum_ms: f64,
        max_ms: f64,
        n: u32,
        alternations: u32,
    }

    static STATS: Mutex<Option<Stats>> = Mutex::new(None);

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_TIMER_LOG").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) fn begun() {
        if !on() {
            return;
        }
        let now = Instant::now();
        let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
        let s = stats.get_or_insert_with(|| Stats {
            since: now,
            last: None,
            last_ms: 0.0,
            bands: [0; 7],
            sum_ms: 0.0,
            max_ms: 0.0,
            n: 0,
            alternations: 0,
        });
        if let Some(last) = s.last.replace(now) {
            let ms = (now - last).as_secs_f64() * 1e3;
            let band = BANDS.iter().position(|&edge| ms < edge).unwrap_or(BANDS.len());
            s.bands[band] += 1;
            s.sum_ms += ms;
            s.max_ms = s.max_ms.max(ms);
            if s.n > 0 && (ms < 20.0 && s.last_ms > 28.0 || ms > 28.0 && s.last_ms < 20.0) {
                s.alternations += 1;
            }
            s.last_ms = ms;
            s.n += 1;
        }
        if now - s.since >= Duration::from_secs(5) && s.n > 0 {
            tracing::info!(
                frames = s.n,
                mean_ms = format_args!("{:.2}", s.sum_ms / f64::from(s.n)),
                max_ms = format_args!("{:.1}", s.max_ms),
                bands = ?s.bands,
                alternations = s.alternations,
                "frame pacing: times between frame beginnings (bands <12, <20, <28, <38, <55, <70, more ms)"
            );
            s.since = now;
            s.bands = [0; 7];
            s.sum_ms = 0.0;
            s.max_ms = 0.0;
            s.n = 0;
            s.alternations = 0;
        }
    }
}

/// Device method: no statistics are kept, so none are returned.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_milliseconds() {
        assert_eq!(parse_ms("16.667"), Some(Duration::from_micros(16_667)));
        assert_eq!(parse_ms(" 8.333 "), Some(Duration::from_micros(8_333)));
        assert_eq!(parse_ms("0"), Some(Duration::ZERO));
        assert_eq!(parse_ms("-1"), None);
        assert_eq!(parse_ms("1001"), None);
        assert_eq!(parse_ms("NaN"), None);
        assert_eq!(parse_ms("fast"), None);
    }

    #[test]
    fn concurrent_waits_claim_independent_ticks() {
        use std::sync::{Arc, Barrier};
        let pacer = Arc::new(Pacer::new());
        let ready = Arc::new(Barrier::new(9));
        let workers: Vec<_> = (0..8).map(|_| {
            let (p, start) = (pacer.clone(), ready.clone());
            std::thread::spawn(move || {
                start.wait();
                p.wait(2, Instant::now() + Duration::from_secs(5), true, false)
            })
        }).collect();
        pacer.interval(Duration::from_millis(2));
        ready.wait();
        let mut ticks: Vec<_> = workers.into_iter().map(|w| {
            let (result, tick) = w.join().unwrap();
            assert_eq!(result, S_OK);
            tick
        }).collect();
        ticks.sort_unstable();
        assert!(ticks.windows(2).all(|pair| pair[0] < pair[1]), "{ticks:?}");
    }

    #[test]
    fn equal_intervals_preserve_phase_and_rate_changes_retire_old_ticks() {
        let pacer = Pacer::new();
        let period = Duration::from_millis(80);
        assert!(pacer.interval(period));
        let epoch = pacer.clock.lock().unwrap().as_ref().unwrap().start;
        for _ in 0..100 {
            assert!(!pacer.interval(period));
        }
        assert_eq!(pacer.clock.lock().unwrap().as_ref().unwrap().start, epoch);
        let (_, tick) = pacer.wait(1, Instant::now() + Duration::from_secs(2), false, false);
        assert!(pacer.interval(period / 2));
        let clock = pacer.clock.lock().unwrap();
        let clock = clock.as_ref().unwrap();
        assert!(clock.first >= tick);
        assert_eq!(clock.last, [clock.first; 3]);
    }

    #[test]
    fn paired_events_share_a_tick_and_zero_timeout_polls_do_not_consume_one() {
        let pacer = Pacer::new();
        pacer.interval(Duration::from_secs(10));
        for kind in [0, 1, 2] {
            assert_eq!(pacer.wait(kind, Instant::now(), false, false).0, TIMEOUT);
            assert_eq!(pacer.wait(kind, Instant::now() + Duration::from_secs(30), false, false), (S_OK, 1));
        }
    }

    #[test]
    fn zero_interval_waits_are_immediate_and_rate_changes_stay_monotonic() {
        let pacer = Pacer::new();
        pacer.interval(Duration::ZERO);
        for tick in 1..=10 {
            assert_eq!(pacer.wait(2, Instant::now(), true, false), (S_OK, tick));
        }
        pacer.interval(Duration::from_millis(1));
        let (hr, tick) = pacer.wait(2, Instant::now() + Duration::from_secs(2), true, false);
        assert_eq!(hr, S_OK);
        assert!(tick > 10);
        pacer.interval(Duration::ZERO);
        assert!(pacer.wait(2, Instant::now(), true, false).1 > tick);
    }

    #[test]
    fn waits_end_on_ticks_and_count_frames() {
        let null = std::ptr::null();
        assert_eq!(set_interval(null, null, 2_000, 1, 0), S_OK);
        let mut first = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut first), S_OK);
        let before = Instant::now();
        let mut second = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut second), S_OK);
        assert!(second > first);
        // At the tick, not at the time-out (a busy PC may wake it late).
        assert!(before.elapsed() <= Duration::from_millis(500));
        assert_eq!(wait(null, 0, 0, std::ptr::null(), 0, &mut second), TIMEOUT);
        // Tokens count frames, a frame started early on a time-out too.
        let mut early = 0;
        let flags = TOKEN_ON_TIMEOUT;
        assert_eq!(
            wait(null, 0, 0, std::ptr::null(), flags, &mut early),
            TIMEOUT
        );
        let mut next = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut next), S_OK);
        assert!(early == second + 1 && next == early + 1);
        assert!(PACER.clock.lock().unwrap().as_ref().unwrap().last[0] >= 2);

        // The title's loop (the clock is global, so in the same test): an
        // origin poll that times out (and starts the frame), then a
        // blocking flip wait. Each flip takes its own tick.
        const FLIP: u32 = 2;
        // (The ticks are far apart, and it may take a few tries: a busy PC
        // wakes a wait tens of milliseconds late at times.)
        assert_eq!(set_interval(null, null, 60_000, 3, 0), S_OK);
        let mut token = 0;
        let mut four = || -> Vec<u64> {
            (0..4)
                .map(|_| {
                    let _ = wait(null, 0, 0, std::ptr::null(), TOKEN_ON_TIMEOUT, &mut token);
                    assert_eq!(
                        wait(null, FLIP, u32::MAX, std::ptr::null(), 0, &mut token),
                        S_OK
                    );
                    PACER.clock.lock().unwrap().as_ref().unwrap().last[2]
                })
                .collect()
        };
        let mut flips = four();
        for _ in 0..10 {
            if flips.windows(2).all(|w| w[1] == w[0] + 1) {
                break;
            }
            flips = four();
        }
        assert!(flips.windows(2).all(|w| w[1] == w[0] + 1), "{flips:?}");
        // Even when a flip wait begins on the tick another just ended on.
        let (_, tick) = PACER.wait(FLIP, Instant::now() + Duration::from_secs(2), true, false);
        assert!(tick > flips[3]);
    }
}

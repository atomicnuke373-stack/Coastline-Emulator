//! The F1 settings menu. F1 shows and hides it while our window has the
//! focus; Up/Down pick a setting, Left/Right change it, Enter runs the line
//! picked (save, save and restart, preload shaders, reset, close), Esc
//! closes. Preloading saves, ends this run and has the launcher make every
//! shader before the title starts again (`VICTORY_PRELOAD=1`, `victory
//! preload`); it asks for a second Enter first. While it is
//! shown the title sees no keyboard (`crate::SETTINGS_MENU_OPEN`, read by the
//! input module); a pad still works.
//!
//! The settings are read once at start, so a change is saved at once (as well as by the save
//! lines) to the file
//! `VICTORY_MENU_FILE` names (`scripts\play-foxhound.ps1` sets it to
//! `victory-settings.txt` in the repository's folder and applies it at every
//! start) and takes effect at the next start; "SAVE AND RESTART" starts the
//! launcher again (`VICTORY_MENU_PLAY`, with `VICTORY_MENU_ARGS`) and ends
//! this run. The `VICTORY_MENU_...` settings are the launcher's own choices
//! (DLSS mode, frame generation, frame rate, console, picture size), which it
//! turns into the layer's switches; the others are the switches themselves.
//! Coastline starts with `VICTORY_COASTLINE_MENU=1`: a supported subset instead
//! writes a revision-bound handoff, and a direct launcher helper waits for this
//! exact process to exit before preparing shaders and starting the next run.
//!
//! In every build. A grouped, colour-coded panel is rasterised only when
//! its contents change, then copied onto the swap chain's buffer. Its
//! portable painter is also used for layout tests and real pixel previews.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
#[cfg(feature = "diagnostics")]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F10;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::font::{colours, glyph};
use super::{Host, HostList, transition};

mod paint;

const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 9);
const COLUMNS: u32 = 60;
/// Lines of the box: a title, a help line, a blank, the settings shown, a
/// blank, what the line picked does (`ABOUT`, else blank), a note and the
/// repository's link.
const ROWS: usize = 20;
const LINES: u32 = ROWS as u32 + 9;
/// The action that preloads shaders, and what is said of it while it is picked.
const PRELOAD: usize = 2;
const ABOUT_PRELOAD: [&str; 3] = [
    "MAKES EVERY SHADER AHEAD, THEN STARTS THE GAME AGAIN.",
    "TAKES A WHILE: MAYBE A LONG TIME, DEPENDING ON HARDWARE.",
    "A LATER UPDATE OF THIS BUILD MAY NEED A NEW PRELOAD.",
];
/// The actions that export and import the game's save (`crate::save_share`), and what is said
/// of them while they are picked.
const EXPORT: usize = 4;
const IMPORT: usize = 5;
const ABOUT_EXPORT: [&str; 3] = [
    "MAKES A ZIP OF YOUR SAVE IN SAVES, IN THE FOLDER OF",
    "GAME_SCARLETT_MASTER.EXE. SEND THAT ZIP TO SHARE IT.",
    "YOUR SAVE STAYS AS IT IS. GAME SETTINGS ARE LEFT OUT.",
];
const ABOUT_IMPORT: [&str; 3] = [
    "PUT A SAVE ZIP INTO SAVES, IN THE FOLDER OF",
    "GAME_SCARLETT_MASTER.EXE, THEN PRESS ENTER HERE AND",
    "PICK IT FROM THE LIST. YOUR GAME SETTINGS ARE KEPT.",
];
/// The list IMPORT SAVE opens: the saves in `Saves`, then a line back to the settings.
const PICK_TITLE: &str = "IMPORT SAVE                       ESC GOES BACK";
const PICK_HELP: &str = "UP/DOWN PICK  ENTER TWICE IMPORTS IT";
const PICK_NONE: &str = "  NONE YET: PUT A SAVE ZIP INTO SAVES IN THE GAME FOLDER";
const PICK_BACK: &str = "BACK TO THE SETTINGS";
const ABOUT_PICK: [&str; 3] = [
    "THE SAVE ZIPS IN SAVES, IN THE GAME FOLDER, NEWEST FIRST.",
    "ENTER TWICE: THE GAME RESTARTS WITH THE SAVE PICKED.",
    "YOUR OLD SAVE IS ZIPPED INTO SAVES FIRST, SO IT IS KEPT.",
];
/// The note after the first Enter on a save in the list: the second one imports it.
const CONFIRM_IMPORT: &str = "ENTER AGAIN: IMPORT IT AND RESTART THE GAME";
/// The longest save name shown in the list.
const IMPORT_NAME: usize = 56;

/// A save's file name as the menu's letters can show it.
fn shown_name(name: &str) -> String {
    name.chars()
        .map(|c| c.to_ascii_uppercase())
        .map(|c| if c.is_ascii() && glyph(c as u8) != glyph(b'#') { c } else { '-' })
        .take(IMPORT_NAME)
        .collect()
}

/// The setting that turns MFG Unlocker on, and what is said of it while it is picked.
const MFG: &str = "VICTORY_MFG_UNLOCKER";
const ABOUT_MFG: [&str; 3] = [
    "A MOD, NOT OURS: DLSS FRAME GEN ON RTX 20 AND 30 CARDS.",
    "ON: DOWNLOADED FROM ITS GITHUB AT THE NEXT START, THEN RUN.",
    "NVIDIA DOES NOT SUPPORT IT. IF THE GAME FAILS, TURN IT OFF.",
];
/// The DLSS setting, and what is said while it is picked on in a start without NVIDIA's files.
const DLSS: &str = "VICTORY_MENU_DLSS";
const ABOUT_NO_DLSS: [&str; 3] = [
    "THE NVIDIA DLSS FILES ARE NOT ON THIS PC YET: THEY ARE",
    "DOWNLOADED FROM NVIDIA ON GITHUB AT THE NEXT START",
    "(ABOUT 70 MB, ONCE). SAVE AND RESTART NOW DOES IT.",
];
/// Frame generation that this run did not start with: it is made ready only at a start with it
/// on (a start with it ready but off held some PCs at 14 fps, #515, #574), so turning it on takes
/// a restart; a run started with it on changes it, or turns it off, live.
const ABOUT_FRAMEGEN_RESTART: [&str; 3] = [
    "RESTART REQUIRED TO ENABLE FRAME GENERATION: THIS RUN",
    "STARTED WITHOUT IT. SAVE AND RESTART NOW TURNS IT ON.",
    "AFTER THAT IT CHANGES, OR TURNS OFF, LIVE.",
];
const FRAMEGEN: &str = "VICTORY_MENU_FRAMEGEN";
/// The console, and the picture row of each: only the one of the console picked is shown.
const CONSOLE: &str = "VICTORY_MENU_CONSOLE";
const X_RES: &str = "VICTORY_MENU_RES";
const S_RES: &str = "VICTORY_MENU_S_RES";
/// The Series S scene sizes and the DLSS mode of each (the picture is 1920x1080). Only DLSS
/// changes it: the title's own FidelityFX path from 540 stopped it at the start (0xc0000094,
/// a division by zero in the title, 2026-11-28), so with DLSS off the scene stays at 720.
const S_MODES: [(&str, &str); 4] = [("1080", "dlaa"), ("720", "quality"), ("626", "balanced"), ("540", "performance")];
const ABOUT_S_RES: [&str; 3] = [
    "THE SIZE THE GAME RENDERS AT. THE PICTURE IS 1920X1080.",
    "OTHER THAN 720 NEEDS DLSS: THIS SETS ITS MODE (1080 IS",
    "DLAA, 720 QUALITY, 626 BALANCED, 540 PERFORMANCE).",
];
/// The note after the first Enter on it: the second one does it.
const CONFIRM_PRELOAD: &str = "ENTER AGAIN: SAVE, CLOSE THE GAME AND PRELOAD";
/// The last line of the box: where this build comes from.
const REPO: &str = "GITHUB.COM/ATOMICNUKE373-STACK/COASTLINE-EMULATOR";
const RIM: u32 = 4;

/// A setting: the variable, its name in the menu, the values it takes
/// (`""`: not set, the build's own default), and whether a change applies at once.
struct Item {
    var: &'static str,
    label: &'static str,
    values: &'static [(&'static str, &'static str)],
    live: bool,
}

const ON_UNSET: &[(&str, &str)] = &[("1", "ON"), ("", "OFF")];
const UNSET_ON: &[(&str, &str)] = &[("", "OFF"), ("1", "ON")];
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "0 OFF")];

/// The first value of each is what the launcher starts with.
#[rustfmt::skip]
const ITEMS: &[Item] = &[
    // The launcher's own choices.
    Item { var: "VICTORY_MENU_DLSS", label: "DLSS", values: &[("quality", "QUALITY"), ("balanced", "BALANCED"), ("performance", "PERFORMANCE"), ("dlaa", "DLAA (NATIVE)"), ("off", "OFF")], live: false },
    Item { var: "VICTORY_MENU_FRAMEGEN", label: "FRAME GENERATION", values: &[("0", "OFF"), ("2", "2X"), ("3", "3X"), ("4", "4X"), ("5", "5X"), ("6", "6X (MOST)")], live: false },
    // DLSS Frame Generation where it runs (RTX 40 and later), else AMD's FSR 3 (2X only).
    Item { var: "VICTORY_MENU_FG_TYPE", label: "FRAME GEN TYPE", values: &[("auto", "AUTO"), ("dlss", "DLSS"), ("fsr", "FSR 3 (OLDER CARDS)")], live: false },
    // Someone else's mod (apps\victory\src\play.rs): downloaded at the next start, then loaded.
    Item { var: MFG, label: "MFG UNLOCKER (MOD, RTX 20/30)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP", values: &[("1000", "NONE"), ("120", "120"), ("60", "60"), ("30", "30 (THE GAME)")], live: false },
    Item { var: "VICTORY_FPS_LINE", label: "FPS AT THE TOP", values: &[("1", "ON"), ("0", "OFF")], live: true },
    Item { var: "VICTORY_PANEL", label: "STATS PANEL (F3)", values: &[("0", "OFF"), ("1", "ON")], live: true },
    Item { var: "VICTORY_FULLSCREEN", label: "FULLSCREEN (NO BORDER)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_MOUSE_CAPTURE", label: "MOUSE CAPTURE", values: UNSET_ON, live: false },
    // Keys and sensitivity in bindings.ini in %LOCALAPPDATA%\victory (apps\victory\src\play.rs).
    Item { var: "VICTORY_MNK", label: "MOUSE AND KEYBOARD", values: UNSET_ON, live: false },
    Item { var: "VICTORY_IME_ENGLISH", label: "ENGLISH KEYBOARD", values: UNSET_ON, live: false },
    Item { var: "VICTORY_MENU_CONSOLE", label: "CONSOLE", values: &[("series-x", "SERIES X"), ("series-s", "SERIES S (FASTER)")], live: false },
    Item { var: X_RES, label: "SERIES X PICTURE", values: &[("1440", "2560X1440"), ("1080to1440", "1080P TO 1440P"), ("4k", "3840X2160")], live: false },
    // In place of SERIES X PICTURE when CONSOLE is Series S.
    Item { var: S_RES, label: "SERIES S PICTURE", values: &[("1080", "1920X1080 (DLAA)"), ("720", "1280X720 (THE GAME)"), ("626", "1113X626"), ("540", "960X540 (FASTEST)")], live: false },
    // The layer's switches.
    Item { var: "VICTORY_DLSS_PRESET", label: "DLSS MODEL", values: &[("", "DEFAULT"), ("k", "K"), ("j", "J"), ("m", "M"), ("l", "L")], live: false },
    Item { var: "VICTORY_AMBIENT", label: "LIGHT ESTIMATE", values: &[("0.8", "0.8"), ("1", "1"), ("0.5", "0.5"), ("", "OFF")], live: false },
    Item { var: "VICTORY_AMBIENT_SPECULAR", label: "REFLECTION ESTIMATE", values: ON_UNSET, live: false },
    Item { var: "VICTORY_AMBIENT_AIR", label: "FOG CAP", values: &[("1.5", "1.5"), ("1", "1"), ("2", "2"), ("", "NONE")], live: false },
    Item { var: "VICTORY_BVH_BUILDER", label: "RAY TRACING (SLOW, BROKEN)", values: UNSET_ON, live: false },
    // On unless "0": a file saved by an earlier version holds an empty value (its OFF) or "1",
    // and both start it on, so nobody keeps it off from before by accident (2026-11-27).
    Item { var: "VICTORY_WATER_LIGHT", label: "WATER LIGHT", values: &[("", "ON"), ("0", "OFF")], live: false },
    Item { var: "VICTORY_LEAVE_OUT", label: "HEAT HAZE AND DECAL DEFRAG", values: &[("02384a60fda6f2d0,731a39171b568298", "LEFT OUT"), ("", "RUN (SLOWER, SMEARS)")], live: false },
    Item { var: "VICTORY_EARLY_DEPTH", label: "EARLY DEPTH TEST", values: ON_UNSET, live: false },
    Item { var: "VICTORY_WC_NO_BACK", label: "SKIP BIG COPY-BACKS", values: ON_UNSET, live: false },
    Item { var: "VICTORY_SOFT_VIEWS", label: "SOFT VIEWS (NO CUT FREEZES)", values: &[("copies", "ON"), ("", "OFF")], live: false },
    Item { var: "VICTORY_TEXTURE_NO_WAIT", label: "TEXTURE NO WAIT", values: ON_UNSET, live: false },
    Item { var: "VICTORY_RELAY", label: "RELAY (SPEED, TRIANGLES)", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_STEPS", label: "CARD STEPS", values: STAGES, live: false },
    Item { var: "VICTORY_INDIRECT_BATCH", label: "INDIRECT BATCH", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_BUFFERS_MIN_KB", label: "CARD COMPARES FROM (KB)", values: &[("64", "64"), ("1024", "1024")], live: false },
    Item { var: "VICTORY_PORT_CONSTANTS", label: "CONSTANTS HEAP IN PLACE", values: UNSET_ON, live: false },
    // THIN records the title's list calls on our threads. On an RTX 5080 with a 6-core CPU heads did not
    // draw with it and frames were slower (14 a second with it, 21 to 28 without): switches for it and for
    // what goes with it. Frame generation needs the line of submissions: without THIN, ASYNC SUBMIT gives it.
    Item { var: "VICTORY_THIN", label: "THIN LISTS (HEADS MAY BE MISSING)", values: ON_UNSET, live: false },
    Item { var: "VICTORY_JOIN_PARTS", label: "JOIN PARTS", values: &[("8", "8"), ("", "1 (OFF)")], live: false },
    Item { var: "VICTORY_ASYNC_SUBMIT", label: "ASYNC SUBMIT (FRAME GEN WITHOUT THIN)", values: UNSET_ON, live: false },
];
/// Coastline owns the tested rendering preset. Only choices its launcher
/// translates and persists are offered here; live overlays remain available.
#[rustfmt::skip]
const COASTLINE_ITEMS: &[Item] = &[
    Item { var: "VICTORY_COASTLINE_RESOLUTION", label: "RESOLUTION PROFILE", values: &[("1080p", "1080P"), ("1440p", "1440P")], live: false },
    Item { var: "VICTORY_COASTLINE_DLSS", label: "UPSCALING REQUEST", values: &[("1", "AUTOMATIC DLSS"), ("0", "GAME")], live: false },
    Item { var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP", values: &[("60", "60")], live: false },
    Item { var: "VICTORY_COASTLINE_LOW_MEMORY", label: "MEMORY SAVING", values: &[("1", "ON"), ("0", "OFF")], live: false },
    Item { var: "VICTORY_MNK", label: "MOUSE AND KEYBOARD", values: &[("0", "OFF"), ("1", "ON")], live: false },
    Item { var: "VICTORY_FPS_LINE", label: "FPS AT THE TOP", values: &[("1", "ON"), ("0", "OFF")], live: true },
    Item { var: "VICTORY_PANEL", label: "STATS PANEL (F3)", values: &[("0", "OFF"), ("1", "ON")], live: true },
];
fn coastline_token(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

/// This format is shared with MenuSettings.ReadPending in Launcher.cs. Never
/// include arbitrary environment settings, game paths or executable arguments.
fn coastline_settings_text(values: &[String], revision: &str, profile: &str) -> std::io::Result<String> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid Coastline settings handoff");
    if !coastline_token(revision) || !matches!(profile, "1080p" | "1440p") || values.len() != COASTLINE_ITEMS.len() {
        return Err(invalid());
    }
    for (item, value) in COASTLINE_ITEMS.iter().zip(values) {
        let valid = if item.var == "VICTORY_MENU_FPS" {
            value.bytes().all(|c| c.is_ascii_digit()) && value.parse::<u32>().is_ok_and(|n| (30..=240).contains(&n))
        } else {
            item.values.iter().any(|(allowed, _)| value.as_str() == *allowed)
        };
        if !valid { return Err(invalid()); }
    }
    Ok(format!(
        "COASTLINE_MENU_V1\r\nRevision={revision}\r\nProfile={profile}\r\nResolution={}\r\nAutomaticDlss={}\r\nLowMemory={}\r\nFpsLimit={}\r\nMouseKeyboard={}\r\nShowFps={}\r\nShowStats={}\r\n",
        values[0], values[1], values[3], values[2], values[4], values[5], values[6],
    ))
}

fn write_coastline_settings(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let temp = path.with_extension(format!("{}-{stamp}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        // Windows rename replaces the destination atomically; an interrupted
        // write keeps either the last complete request or the next one.
        std::fs::rename(&temp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(temp); }
    result
}

fn coastline_restart_command(launcher: &std::path::Path, home: &std::path::Path, pid: u32, started: u64, revision: &str, token: &str, preload: bool) -> std::io::Result<std::process::Command> {
    use std::os::windows::process::CommandExt;
    if !launcher.is_absolute() || !home.is_absolute() || pid == 0 || started == 0 || !coastline_token(revision) || !coastline_token(token)
        || !launcher.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("Coastline.exe"))
    {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid Coastline restart identity"));
    }
    let mut command = std::process::Command::new(launcher);
    command.arg("--profile-dir").arg(home).arg("--restart-engine")
        .arg(pid.to_string()).arg(started.to_string()).arg(revision).arg(token).arg(if preload { "all" } else { "play" })
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().to_ascii_uppercase().starts_with("VICTORY_") { command.env_remove(key); }
    }
    Ok(command)
}

/// A direct launcher helper first validates and acknowledges this exact process.
/// It holds a process handle and waits for its complete exit before creating the
/// launcher window or starting preparation. A failed handoff keeps this game open.
fn coastline_restart(preload: bool) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, GetProcessTimes, TerminateProcess, WaitForSingleObject};
    let token = get("VICTORY_COASTLINE_SESSION");
    let revision = get("VICTORY_COASTLINE_REVISION");
    let launcher = std::path::PathBuf::from(get("VICTORY_COASTLINE_LAUNCHER"));
    let home = std::path::PathBuf::from(get("VICTORY_HOME"));
    let mut times: [FILETIME; 4] = unsafe { std::mem::zeroed() };
    // SAFETY: all pointers address separate live FILETIME values.
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut times[0], &mut times[1], &mut times[2], &mut times[3]) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let started = (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
    let mut command = coastline_restart_command(&launcher, &home, std::process::id(), started, &revision, &token, preload)?;
    let name: Vec<u16> = format!("Local\\Coastline-Restart-{token}").encode_utf16().chain(Some(0)).collect();
    // SAFETY: a nul-terminated event name, default security, and a new owned handle.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if event.is_null() { return Err(std::io::Error::last_os_error()); }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(event); }
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a restart is already pending"));
    }
    let result = (|| {
        let mut child = command.spawn()?;
        let began = std::time::Instant::now();
        let acknowledged = loop {
            match child.try_wait() {
                Ok(Some(_)) => break Err(std::io::Error::other("Coastline refused the restart request")),
                Ok(None) => {},
                Err(e) => break Err(e),
            }
            match unsafe { WaitForSingleObject(event, 50) } {
                WAIT_OBJECT_0 => break Ok(()),
                WAIT_TIMEOUT if began.elapsed() < Duration::from_secs(10) => {},
                WAIT_TIMEOUT => break Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "Coastline did not accept the restart")),
                _ => break Err(std::io::Error::last_os_error()),
            }
        };
        if acknowledged.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        acknowledged
    })();
    unsafe { CloseHandle(event); }
    result?;
    // Preserve the existing exit workaround for Streamline DLL unload hangs.
    // The acknowledged helper cannot launch again until this process is gone.
    unsafe { TerminateProcess(GetCurrentProcess(), 0); }
    std::process::exit(0);
}
/// The lines after the settings.
const ACTIONS: [&str; 8] = [
    "SAVE AND RESTART NOW",
    "SAVE FOR NEXT START",
    "PRELOAD SHADERS (RESTARTS THE GAME)",
    "RESET ALL TO PLAY DEFAULTS",
    "EXPORT SAVE (TO SAVES IN THE GAME FOLDER)",
    "IMPORT SAVE (PICK FROM SAVES)",
    "KEY BINDINGS (MOUSE AND KEYBOARD)",
    "CLOSE",
];
/// The action that opens the list of key bindings ([`binds`]).
const BINDS: usize = 6;
const BINDS_TITLE: &str = "KEY BINDINGS                      ESC GOES BACK";
const BINDS_HELP: &str = "UP/DOWN PICK  ENTER, THEN A KEY OR MOUSE BUTTON";
const BINDS_BACK: &str = "BACK TO THE SETTINGS";
const BINDS_OFF: &str = "TURN ON MOUSE AND KEYBOARD AND RESTART FIRST";
const ABOUT_BINDS: [&str; 3] = [
    "THE KEY OR MOUSE BUTTON PRESSED REPLACES THE LINE KEYS.",
    "ESC CANCELS. LEFT/RIGHT CHANGES THE SENSITIVITY.",
    "SAVED TO BINDINGS.INI AND USED AT ONCE.",
];

fn get(var: &str) -> String {
    std::env::var(var).unwrap_or_default()
}

/// Where the menu saves: the file `VICTORY_MENU_FILE` names (`victory play` sets it); else,
/// however the game was started (a script, another launcher), the one `victory play` reads at
/// every start, `victory-settings.txt` in `VICTORY_HOME` or `%LOCALAPPDATA%\victory`.
fn settings_file() -> Option<std::path::PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    set("VICTORY_MENU_FILE")
        .or_else(|| set("VICTORY_HOME").map(|home| home.join("victory-settings.txt")))
        .or_else(|| set("LOCALAPPDATA").map(|base| base.join("victory").join("victory-settings.txt")))
}

/// The first start of a new victory.exe: the seconds it plays before it starts
/// again by itself (`VICTORY_WARMUP_RESTART`, set by the launcher while the exe
/// has no mark under `%LOCALAPPDATA%\victory\warmed`). On the RTX 5070, every
/// new build's first run stayed at a flat 14 fps (Present ~40 ms) for as long as
/// it ran, and every later run was normal (27-29 fps), even after a first run of
/// 45 seconds; a copy of an exe already run was fast at once (2026-11-27). Likely
/// the driver's cache of the program; not ours to fix, so it is run through once.
/// Draws in a frame from which the warm-up's time counts: the game's scenes
/// (loading into the world: about 300, in the world: thousands), not its
/// title screen and menus (about 10).
const SCENE_DRAWS: u64 = 100;

pub(crate) fn warmup_seconds() -> Option<u64> {
    get("VICTORY_WARMUP_RESTART").parse().ok().filter(|s| *s > 0)
}

/// Marks this victory.exe as warmed up, whether it went down. Only a
/// written mark can end the warm-up: the launcher arms a new one whenever
/// none exists (`apps/victory/src/play.rs`, `warmup_mark`), so the write's
/// result is what decides whether the restart is safe to do.
fn mark_written(mark: &std::path::Path) -> bool {
    if let Some(dir) = mark.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(mark, "this victory.exe was warmed up (its first start, then a restart)\r\n").is_ok()
}

/// The start's notice lines for the warm-up start ([`warmup_seconds`]).
pub(crate) fn warmup_notice(seconds: u64) -> Vec<String> {
    vec![
        "FIRST START OF THIS VERSION: A ONE-TIME WARM-UP".to_owned(),
        format!("THE GAME RESTARTS BY ITSELF {seconds} SECONDS AFTER IT"),
        "LOADS INTO THE GAME (PRESS A AT THE TITLE SCREEN)".to_owned(),
        "THIS HAPPENS ONCE PER NEW VERSION, AND IS NEEDED:".to_owned(),
        "WITHOUT IT THE FIRST RUN STAYS AT ABOUT 14 FPS".to_owned(),
        String::new(),
    ]
}

/// Starts `command_line` in a console window of its own, with that console's input and output.
/// (`std::process::Command` always hands its child this process's standard handles: the restarted
/// launcher then wrote into the old launcher's pipe and log, not its own window, and kept the old
/// launcher waiting on that pipe.)
fn new_console(command_line: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
    let mut line: Vec<u16> = command_line.encode_utf16().chain(Some(0)).collect();
    // SAFETY: plain structs, zero is their empty value.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `line` is a writable, terminated UTF-16 string; no handles inherited; this
    // process's environment and folder.
    let made = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NEW_CONSOLE,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if made == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the two handles CreateProcessW gave, closed once.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

/// Whether a change of `item` shows at once. Frame generation does when this run started with
/// it ready (the launcher asks for that whenever Streamline is there).
fn live(item: &Item) -> bool {
    item.live || (item.var == "VICTORY_MENU_FRAMEGEN" && crate::streamline::framegen_live())
}

/// Whether the frame-rate line is shown at the top while the menu is closed
/// (`VICTORY_FPS_LINE=0`: not; the menu changes it).
fn fps_line_on() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| AtomicBool::new(std::env::var_os("VICTORY_FPS_LINE").is_none_or(|v| v != "0")))
}

/// That line: the frames rendered a second and, while frame generation shows more, those shown.
fn fps_line() -> Option<String> {
    if !fps_line_on().load(Ordering::Relaxed) {
        return None;
    }
    // The stats panel has that corner (F3), and says the same.
    if super::panel::shown().load(Ordering::Relaxed) {
        return None;
    }
    let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    Some(match crate::streamline::shown_per_frame() {
        1 => format!("FPS: {fps:.1}"),
        per => format!("FPS: {fps:.1}  FG: {:.1}", fps * f64::from(per)),
    })
}

/// The index of `value` among the item's values (an unknown value: shown as
/// itself, at the end).
fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

/// What the menu shows for `value`: its label, an unknown value as itself,
/// and a value the launcher did not set (a start without play.ps1) as
/// "NOT SET" rather than a blank.
fn shown_value(item: &Item, value: &str) -> String {
    match index_of(item, value) {
        Some(i) => item.values[i].1.to_owned(),
        None if value.is_empty() => "NOT SET".to_owned(),
        None => value.to_ascii_uppercase(),
    }
}

/// Keys pressed, gathered on a thread of their own every 10 ms: a frame
/// lasts 50 ms and more, and a short press would fall between two frames.
fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new().name("settings menu keys".into()).spawn(|| {
            const WATCHED: [u16; 7] = [VK_F1, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_ESCAPE];
            let mut was = [false; WATCHED.len()];
            #[cfg(feature = "diagnostics")]
            let mut capture_was_down = false;
            loop {
                std::thread::sleep(Duration::from_millis(10));
                let mut process = 0;
                // SAFETY: plain queries; room for the answer.
                unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                let ours = process == std::process::id();
                #[cfg(feature = "diagnostics")]
                if crate::capture::folder().is_some() {
                    // SAFETY: same foreground key query as the menu keys below.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(VK_F10)) } < 0;
                    if down && !capture_was_down {
                        crate::capture::request();
                    }
                    capture_was_down = down;
                }
                for (i, &vk) in WATCHED.iter().enumerate() {
                    // SAFETY: a plain query.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                    if down && !was[i] {
                        keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                    }
                    was[i] = down;
                }
            }
        });
        Mutex::new(Vec::new())
    })
}

fn lit(lines: &[String], x: u32, y: u32) -> bool {
    let (Some(x), Some(y)) = (x.checked_sub(RIM), y.checked_sub(RIM)) else {
        return false;
    };
    if x % CELL.0 >= GLYPH.0 || y % CELL.1 >= GLYPH.1 || x / CELL.0 >= COLUMNS {
        return false;
    }
    let Some(&c) = lines.get((y / CELL.1) as usize).and_then(|l| l.as_bytes().get((x / CELL.0) as usize)) else {
        return false;
    };
    (glyph(c.to_ascii_uppercase())[(y % CELL.1) as usize] >> (GLYPH.0 - 1 - x % CELL.0)) & 1 != 0
}

fn painted(lines: &[String], scale: u32, colours: [&[u8]; 2], pitch: usize, (width, height): (u32, u32)) -> Vec<u8> {
    let bytes = colours[0].len();
    let mut out = vec![0; pitch * height as usize];
    for y in 0..height / scale {
        let top = pitch * (y * scale) as usize;
        for x in 0..width / scale {
            let colour = colours[usize::from(lit(lines, x, y))];
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bytes;
                out[at..at + bytes].copy_from_slice(colour);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    out
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    dimensions: (u32, u32),
    pitch: u32,
    card: ID3D12Resource,
    /// The card's buffer was copied into before (it is in the copy-source state;
    /// at first it is in the common state, promoted by the first copy).
    used: bool,
}

// SAFETY: free-threaded resources, accessed under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32, dimensions: (u32, u32)) -> Option<Buffers> {
        let (width, height) = dimensions;
        let pitch = (width * colours(format)?[0].len() as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Buffers { format, scale, dimensions, pitch, card: card?, used: false })
    }

    fn write(&mut self, list: &HostList, lines: &[String]) -> bool {
        let Some(colours) = colours(self.format) else { return false };
        let picture = painted(lines, self.scale, colours, self.pitch as usize, self.dimensions);
        self.upload(list, &picture)
    }

    fn write_panel(&mut self, list: &HostList, screen: &paint::Screen, layout: paint::Layout) -> bool {
        let format = match self.format {
            DXGI_FORMAT_R8G8B8A8_UNORM => paint::PixelFormat::Rgba8,
            DXGI_FORMAT_B8G8R8A8_UNORM => paint::PixelFormat::Bgra8,
            DXGI_FORMAT_R10G10B10A2_UNORM => paint::PixelFormat::Rgb10A2,
            DXGI_FORMAT_R16G16B16A16_FLOAT => paint::PixelFormat::Rgba16Float,
            _ => return false,
        };
        let picture = paint::render(screen, layout, format, self.pitch as usize, glyph);
        self.upload(list, &picture)
    }

    fn upload(&mut self, list: &HostList, picture: &[u8]) -> bool {
        let size = u64::from(self.pitch) * u64::from(self.dimensions.1);
        assert_eq!(picture.len() as u64, size);
        // The list owns this slice until GPU completion and reset. A fixed
        // four-image ring could overwrite an earlier repaint while a slow
        // GPU still had that copy queued. Small FPS uploads use the existing
        // scratch pool; a settings image is allocated only when it changes.
        // CopyBufferRegion needs an offset within `upload`. `scratch_held`
        // instead returns a GPU virtual address for descriptor bindings.
        let Some((upload, offset, data)) = list.scratch_at(size) else { return false };
        list.keep(&self.card);
        // SAFETY: the exclusive mapped slice has `size` bytes and stays
        // immutable until the list completes. Its card is retained above.
        unsafe {
            std::ptr::copy_nonoverlapping(picture.as_ptr(), data, picture.len());
            if std::mem::replace(&mut self.used, true) {
                list.list.ResourceBarrier(&[transition(&self.card, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
            }
            list.list.CopyBufferRegion(&self.card, 0, &upload, offset, size);
            list.list.ResourceBarrier(&[transition(&self.card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        }
        true
    }
}

/// The menu of a presenter.
pub(super) struct Menu {
    coastline: bool,
    /// The values chosen, by item (as at start until changed).
    values: Vec<String>,
    /// The values at start.
    started: Vec<String>,
    /// The line picked: an item, or an action after them.
    at: usize,
    note: String,
    changed: bool,
    /// What the buffer holds: the frame-rate line, or (none) the menu's lines.
    painted: Option<String>,
    buffers: Option<Buffers>,
    /// Keep the tiny FPS upload separate: opening the larger panel must not
    /// make every subsequent FPS update upload a full settings image.
    fps_buffers: Option<Buffers>,
    failed: bool,
    /// The saves in `Saves` that can be imported (read when the menu opens), and the line
    /// picked in their list (`imports.len()`: the line back), shown while `picking`.
    imports: Vec<String>,
    import_at: usize,
    picking: bool,
    /// The key bindings list, while it is shown.
    binds: Option<binds::Binds>,
}

impl Menu {
    pub(super) fn new() -> Menu {
        // Start the key thread now: F1 must be seen while the menu is closed.
        let _ = keys();
        // `VICTORY_MENU_OPEN=1`: shown from the start (to look at it in a run nobody presses keys in).
        if std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            crate::SETTINGS_MENU_OPEN.store(true, Ordering::Relaxed);
        }
        let coastline = get("VICTORY_COASTLINE_MENU") == "1";
        let items = if coastline { COASTLINE_ITEMS } else { ITEMS };
        let values: Vec<String> = items.iter().map(|i| get(i.var)).collect();
        Menu { coastline, started: values.clone(), values, at: 0, note: String::new(), changed: true, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None }
    }

    fn items(&self) -> &'static [Item] {
        if self.coastline { COASTLINE_ITEMS } else { ITEMS }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    /// The value of the setting `var` as the menu holds it now.
    fn value(&self, var: &str) -> &str {
        self.items().iter().position(|i| i.var == var).map_or("", |i| self.values[i].as_str())
    }

    /// Row `row` is left out: the picture row of the console not picked.
    fn hidden(&self, row: usize) -> bool {
        let series_s = self.value(CONSOLE) == "series-s";
        self.items().get(row).is_some_and(|i| if series_s { i.var == X_RES } else { i.var == S_RES })
    }

    /// The rows shown, settings then actions.
    fn rows(&self) -> Vec<usize> {
        (0..self.items().len() + ACTIONS.len()).filter(|r| !self.hidden(*r)).collect()
    }

    /// The row shown `step` (+1 / -1) from the one picked, round the ends.
    fn step(&self, step: isize) -> usize {
        let rows = self.rows();
        let n = rows.len() as isize;
        match rows.iter().position(|r| *r == self.at) {
            Some(p) => rows[(p as isize + step).rem_euclid(n) as usize],
            None => rows.iter().copied().find(|r| *r > self.at).unwrap_or(rows[0]),
        }
    }

    fn lines(&self) -> Vec<String> {
        if self.picking {
            return self.pick_lines();
        }
        if let Some(b) = &self.binds {
            return self.bind_lines(b);
        }
        let rows = self.rows();
        let total = rows.len();
        let at = rows.iter().position(|r| *r == self.at).unwrap_or(0);
        let first = at.saturating_sub(ROWS / 2).min(total.saturating_sub(ROWS));
        let mut out = vec![
            "SETTINGS                       F1 OR ESC CLOSES".to_owned(),
            "UP/DOWN PICK  LEFT/RIGHT CHANGE  ENTER DOES IT".to_owned(),
            String::new(),
        ];
        for &row in &rows[first..(first + ROWS).min(total)] {
            let cursor = if row == self.at { '>' } else { ' ' };
            let line = if let Some(item) = self.items().get(row) {
                let value = &self.values[row];
                let shown = shown_value(item, value);
                let mark = if self.coastline && !live(item) {
                    if *value != self.started[row] { " *RESTART" } else { " RESTART" }
                } else if *value != self.started[row] { if live(item) { " *LIVE" } else { " *" } } else if live(item) { " LIVE" } else { "" };
                format!("{cursor} {:<27} < {shown} >{mark}", item.label)
            } else {
                let action = row - self.items().len();
                let label = if self.coastline && action == 3 { "RESET SUPPORTED SETTINGS TO COASTLINE DEFAULTS" } else { ACTIONS[action] };
                format!("{cursor} {label}")
            };
            out.push(line.chars().take(COLUMNS as usize).collect());
        }
        while out.len() < 3 + ROWS {
            out.push(String::new());
        }
        out.push(String::new());
        let about = if self.coastline && self.at == self.items().len() + PRELOAD {
            ["CLOSES THIS GAME, THEN PREPARES THE FULL RECORDED", "PIPELINE CATALOGUE BEFORE STARTING THE GAME AGAIN.", "CANCEL IN COASTLINE TO KEEP THE GAME CLOSED."]
        } else if self.coastline && self.items().get(self.at).is_some_and(|i| i.var == "VICTORY_COASTLINE_DLSS") {
            ["AUTOMATIC REQUESTS DLSS QUALITY IF FILES ARE PRESENT.", "USE COASTLINE SETTINGS TO INSTALL THE NVIDIA FILES.", "THIS CHOICE APPLIES AFTER RESTART. IT IS NOT LIVE."]
        } else if self.at == self.items().len() + PRELOAD {
            ABOUT_PRELOAD
        } else if self.at == self.items().len() + EXPORT {
            ABOUT_EXPORT
        } else if self.at == self.items().len() + IMPORT {
            ABOUT_IMPORT
        } else if self.items().get(self.at).is_some_and(|i| i.var == MFG) {
            ABOUT_MFG
        } else if self.items().get(self.at).is_some_and(|i| i.var == S_RES) {
            ABOUT_S_RES
        } else if self.items().get(self.at).is_some_and(|i| i.var == DLSS)
            && !matches!(self.values[self.at].as_str(), "" | "off")
            && std::env::var_os("VICTORY_STREAMLINE_DIR").is_none()
        {
            ABOUT_NO_DLSS
        } else if self.items().get(self.at).is_some_and(|i| i.var == FRAMEGEN && !live(i))
            && !matches!(self.values[self.at].as_str(), "" | "0")
        {
            ABOUT_FRAMEGEN_RESTART
        } else {
            [""; 3]
        };
        out.extend(about.iter().map(|l| (*l).to_owned()));
        out.push(if self.note.is_empty() { "* = CHANGED: APPLIES AT THE NEXT START UNLESS LIVE".to_owned() } else { self.note.clone() });
        out.push(REPO.to_owned());
        out
    }

    /// A presentation model only: selection indices and setting/action
    /// dispatch still use the same rows as keyboard navigation.
    fn screen(&self) -> paint::Screen {
        use paint::{Badge, Row, Screen};
        let old_lines = self.lines();
        let mut detail: [String; 3] = std::array::from_fn(|i| old_lines.get(4 + ROWS + i).cloned().unwrap_or_default());
        let brand = "COASTLINE";
        let note = if self.note.is_empty() { "AMBER MARKS CHANGES. RESTART AND LIVE LABELS SHOW WHEN THEY APPLY.".to_owned() } else { self.note.clone() };
        let (title, subtitle, rows, help) = if self.picking {
            let mut rows: Vec<Row> = self.imports.iter().enumerate().map(|(index, name)| Row {
                label: shown_name(name), value: String::new(), group: "AVAILABLE SAVES", badge: Badge::Enter,
                changed: false, selected: self.import_at == index,
            }).collect();
            rows.push(Row { label: "BACK TO SETTINGS".to_owned(), value: String::new(), group: "ACTIONS", badge: Badge::Enter, changed: false, selected: self.import_at >= self.imports.len() });
            let subtitle = if self.imports.is_empty() { "NO SAVES FOUND. ADD A SAVE ZIP TO THE GAME SAVE FOLDER.".to_owned() }
                else { format!("{} AVAILABLE. YOUR CURRENT SAVE IS BACKED UP BEFORE IMPORT.", self.imports.len()) };
            ("IMPORT SAVE", subtitle, rows, "UP/DOWN SELECT   ENTER TWICE IMPORTS   ESC BACK   F1 CLOSE")
        } else if let Some(bindings) = &self.binds {
            let mut rows: Vec<Row> = binds::ROWS.iter().enumerate().map(|(index, (name, label))| {
                let value = bindings.value(name);
                Row { label: (*label).to_owned(), value: if value.is_empty() { "NONE".to_owned() } else { value },
                    group: if *name == binds::SENSITIVITY { "MOUSE" } else { "CONTROLS" }, badge: Badge::Live,
                    changed: false, selected: bindings.at == index }
            }).collect();
            rows.push(Row { label: "BACK TO SETTINGS".to_owned(), value: String::new(), group: "ACTIONS", badge: Badge::Enter, changed: false, selected: bindings.at >= binds::ROWS.len() });
            ("KEY BINDINGS", "CHOOSE A CONTROL, THEN PRESS ENTER TO ASSIGN A KEY.".to_owned(), rows,
                "UP/DOWN SELECT   ENTER REBIND   LEFT/RIGHT SENSITIVITY   ESC BACK")
        } else {
            let rows = self.rows().into_iter().map(|index| {
                if let Some(item) = self.items().get(index) {
                    let label = if self.coastline {
                        match item.var {
                            "VICTORY_COASTLINE_RESOLUTION" => "RESOLUTION",
                            "VICTORY_COASTLINE_DLSS" => "UPSCALING",
                            "VICTORY_MENU_FPS" => "FRAME RATE CAP",
                            "VICTORY_COASTLINE_LOW_MEMORY" => "MEMORY SAVING",
                            "VICTORY_MNK" => "MOUSE AND KEYBOARD",
                            "VICTORY_FPS_LINE" => "SHOW FPS",
                            "VICTORY_PANEL" => "STATISTICS PANEL",
                            _ => item.label,
                        }
                    } else { item.label };
                    let group = if self.coastline {
                        match index { 0..=3 => "DISPLAY AND PERFORMANCE", 4 => "INPUT", _ => "ON-SCREEN INFORMATION" }
                    } else { "SETTINGS" };
                    Row { label: label.to_owned(), value: shown_value(item, &self.values[index]), group,
                        badge: if live(item) { Badge::Live } else { Badge::Restart },
                        changed: self.started.get(index).is_some_and(|started| *started != self.values[index]), selected: self.at == index }
                } else {
                    let label = match index - self.items().len() {
                        0 => "SAVE AND RESTART", 1 => "SAVE FOR NEXT START", PRELOAD => "PREPARE SHADERS",
                        3 => "RESET SETTINGS", EXPORT => "EXPORT SAVE", IMPORT => "IMPORT SAVE", BINDS => "KEY BINDINGS", _ => "BACK TO GAME",
                    };
                    Row { label: label.to_owned(), value: String::new(), group: "SESSION ACTIONS", badge: Badge::Enter, changed: false, selected: self.at == index }
                }
            }).collect();
            if detail.iter().all(String::is_empty) {
                let messages = if let Some(item) = self.items().get(self.at) {
                    if live(item) {
                        ["THIS SETTING APPLIES IMMEDIATELY TO THE CURRENT SESSION.", "LEFT/RIGHT CHANGES THE VALUE. ENTER ALSO CYCLES IT.", "CHANGES ARE SAVED AUTOMATICALLY."]
                    } else {
                        ["THIS SETTING TAKES EFFECT THE NEXT TIME THE GAME STARTS.", "LEFT/RIGHT CHANGES THE VALUE. ENTER ALSO CYCLES IT.", "USE SAVE AND RESTART WHEN YOU ARE READY TO APPLY IT."]
                    }
                } else {
                    match self.at - self.items().len() {
                        0 => ["SAVE YOUR CHOICES AND RESTART THE GAME THROUGH THE LAUNCHER.", "THE CURRENT GAME PROCESS CLOSES BEFORE THE NEXT ONE STARTS.", "RESTART SETTINGS APPLY TO THE NEW SESSION."],
                        1 => ["SAVE YOUR CHOICES FOR THE NEXT TIME YOU START THE GAME.", "YOU CAN CONTINUE PLAYING IN THE CURRENT SESSION.", "LIVE SETTINGS ARE ALREADY ACTIVE."],
                        3 => ["RESTORE DEFAULT VALUES FOR THE SETTINGS SHOWN HERE.", "LIVE VALUES CHANGE NOW. OTHER VALUES NEED A RESTART.", "GAME SAVES ARE NOT CHANGED."],
                        BINDS => ["CUSTOMISE KEYBOARD AND MOUSE CONTROLS.", "TURN ON MOUSE AND KEYBOARD AND RESTART TO ENABLE THEM.", "BINDINGS AND SENSITIVITY APPLY IMMEDIATELY ONCE ENABLED."],
                        _ => ["CLOSE THIS PANEL AND RETURN TO THE GAME.", "F1 OR ESC ALSO CLOSES THE PANEL.", ""],
                    }
                };
                detail = messages.map(str::to_owned);
            }
            ("SETTINGS", String::new(), rows,
                "UP/DOWN SELECT   LEFT/RIGHT CHANGE   ENTER SELECT   F1/ESC CLOSE")
        };
        Screen { brand, title, subtitle, rows, detail, note, help }
    }

    /// The list KEY BINDINGS opens, in the box's lines.
    fn bind_lines(&self, b: &binds::Binds) -> Vec<String> {
        let mut out = vec![BINDS_TITLE.to_owned(), BINDS_HELP.to_owned(), String::new()];
        let total = binds::ROWS.len() + 1;
        let first = b.at.saturating_sub(ROWS / 2).min(total.saturating_sub(ROWS));
        for row in first..(first + ROWS).min(total) {
            let cursor = if row == b.at { '>' } else { ' ' };
            let line = match binds::ROWS.get(row) {
                Some((name, label)) => {
                    let value = b.value(name);
                    format!("{cursor} {label:<27} {}", if value.is_empty() { "NONE" } else { &value })
                }
                None => format!("{cursor} {BINDS_BACK}"),
            };
            out.push(line.chars().take(COLUMNS as usize).collect());
        }
        while out.len() < 3 + ROWS {
            out.push(String::new());
        }
        out.push(String::new());
        out.extend(ABOUT_BINDS.iter().map(|l| (*l).to_owned()));
        out.push(if self.note.is_empty() { "* = CHANGED: APPLIES AT THE NEXT START UNLESS LIVE".to_owned() } else { self.note.clone() });
        out.push(REPO.to_owned());
        out
    }

    /// While a binding waits for its key: the key or button pressed is written.
    fn hear_binding(&mut self) {
        let Some(b) = self.binds.as_mut() else { return };
        let Some(vk) = b.heard() else { return };
        let (name, label) = binds::ROWS[b.at];
        let key = binds::name(vk);
        self.note = if b.set(name, &key) { format!("{label}: {}", key.to_ascii_uppercase()) } else { "COULD NOT SAVE BINDINGS.INI".to_owned() };
        self.note = self.note.chars().take(COLUMNS as usize).collect();
        self.changed = true;
    }

    /// The list IMPORT SAVE opens, in the box's lines.
    fn pick_lines(&self) -> Vec<String> {
        let mut out = vec![PICK_TITLE.to_owned(), PICK_HELP.to_owned(), String::new()];
        if self.imports.is_empty() {
            out.push(PICK_NONE.to_owned());
        }
        let rows = ROWS - (out.len() - 3);
        let total = self.imports.len() + 1;
        let first = self.import_at.saturating_sub(rows / 2).min(total.saturating_sub(rows));
        for row in first..(first + rows).min(total) {
            let cursor = if row == self.import_at { '>' } else { ' ' };
            let name = self.imports.get(row).map_or_else(|| PICK_BACK.to_owned(), |n| shown_name(n));
            out.push(format!("{cursor} {name}").chars().take(COLUMNS as usize).collect());
        }
        while out.len() < 3 + ROWS {
            out.push(String::new());
        }
        out.push(String::new());
        out.extend(ABOUT_PICK.iter().map(|l| (*l).to_owned()));
        out.push(if self.note.is_empty() { format!("{} IN SAVES", self.imports.len()) } else { self.note.clone() });
        out.push(REPO.to_owned());
        out
    }

    /// Changes item `i` by `step` (+1 / -1) through its values.
    fn change(&mut self, i: usize, step: isize) {
        let item = &self.items()[i];
        if self.coastline && item.var == "VICTORY_MENU_FPS" {
            let fps = self.values[i].parse::<isize>().unwrap_or(60);
            self.values[i] = (fps + step).clamp(30, 240).to_string();
            self.note.clear();
            return;
        }
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 { if step > 0 { 0 } else { n - 1 } } else { (now + step).rem_euclid(n) };
        self.values[i] = item.values[next as usize].0.to_owned();
        if live(item) {
            self.apply_live(i);
        }
        self.note.clear();
        if item.var == FRAMEGEN && !live(item) && !matches!(self.values[i].as_str(), "" | "0") {
            "RESTART REQUIRED TO ENABLE FRAME GENERATION".clone_into(&mut self.note);
        }
        self.match_series_s(item.var);
    }

    /// On Series S the scene's size and DLSS's mode are one choice: a change of either
    /// (`changed`) sets the other. DLSS off is the game's 720, and 720 picked leaves it off.
    fn match_series_s(&mut self, changed: &str) {
        let (Some(dlss), Some(res)) = (self.items().iter().position(|i| i.var == DLSS), self.items().iter().position(|i| i.var == S_RES)) else {
            return;
        };
        if self.value(CONSOLE) != "series-s" {
            return;
        }
        let off = matches!(self.values[dlss].as_str(), "" | "off");
        if changed == DLSS {
            let size = S_MODES.iter().find(|(_, m)| *m == self.values[dlss]).map_or("720", |(s, _)| *s);
            size.clone_into(&mut self.values[res]);
        } else if changed == S_RES
            && !(off && self.values[res] == "720")
            && let Some((_, mode)) = S_MODES.iter().find(|(s, _)| *s == self.values[res])
        {
            (*mode).clone_into(&mut self.values[dlss]);
        }
    }

    /// A setting the build reads at each use: changed in this run's environment at once.
    fn apply_live(&self, i: usize) {
        let (var, value) = (self.items()[i].var, &self.values[i]);
        // SAFETY: the variables changed here are read by this build with
        // std::env::var at each use; Windows' environment block is locked by
        // the process heap's routines, and std holds its own lock.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            // Off (0) or the frames shown for each one rendered, from the next present on.
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "VICTORY_FPS_LINE" => fps_line_on().store(value != "0", Ordering::Relaxed),
            "VICTORY_PANEL" => super::panel::shown().store(value == "1", Ordering::Relaxed),
            _ => {}
        }
    }

    /// Writes the changed values over those in the settings file.
    fn save(&mut self) -> bool {
        let Some(path) = settings_file() else {
            self.note = "NO FOLDER FOR THE SETTINGS FILE".to_owned();
            return false;
        };
        if self.coastline {
            let result = coastline_settings_text(&self.values, &get("VICTORY_COASTLINE_REVISION"), &get("VICTORY_COASTLINE_PROFILE"))
                .and_then(|text| write_coastline_settings(&path, &text));
            return match result {
                Ok(()) => {
                    // Keep the start values: saving a non-live choice does not
                    // make it effective in the currently running renderer.
                    self.note = "SAVED. RESTART CHOICES APPLY AT THE NEXT START".to_owned();
                    true
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Coastline menu: settings not saved");
                    self.note = "COULD NOT SAVE COASTLINE SETTINGS".to_owned();
                    false
                }
            };
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        for (i, item) in self.items().iter().enumerate() {
            if self.values[i] == self.started[i] {
                continue;
            }
            kept.retain(|(k, _)| k != item.var);
            kept.push((item.var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from("# Saved by the F1 menu; applied over the play settings at every start (an empty value: unset).\r\n");
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        match std::fs::write(&path, text) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "settings menu: saved");
                self.started = self.values.clone();
                self.note = if std::env::var_os("VICTORY_MENU_FILE").is_some() {
                    "SAVED. APPLIES AT THE NEXT START"
                } else {
                    // Started some other way (a script, another launcher): the file `victory play`
                    // reads at every start, which this start did not.
                    "SAVED. APPLIES WHEN COASTLINE STARTS THE GAME"
                }
                .to_owned();
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                false
            }
        }
    }

    /// Starts the launcher again in a new console, a few seconds on, and ends this run.
    /// `preload`: the launcher makes every shader first (`VICTORY_PRELOAD=1`, for that start alone).
    fn restart(&mut self, preload: bool) {
        if self.coastline {
            if let Err(e) = coastline_restart(preload) {
                tracing::warn!(error = %e, "Coastline menu: restart handoff failed");
                self.note = "RESTART FAILED. CLOSE COASTLINE AND TRY AGAIN".to_owned();
            }
            return;
        }
        let Some(play) = std::env::var_os("VICTORY_MENU_PLAY") else {
            self.note = "SAVED. START THE LAUNCHER AGAIN YOURSELF".to_owned();
            return;
        };
        let play = play.to_string_lossy().replace('\'', "''");
        let args = get("VICTORY_MENU_ARGS");
        // The preload is asked by VICTORY_PRELOAD=1, which both launchers read (victory.exe's is
        // `--preload`, the script's `-Preload`: the script's flag given to victory.exe was refused,
        // and the window closed before it could be read, 2026-11-27). A launcher that fails keeps
        // its window until Enter.
        let command = format!(
            "Start-Sleep 3; {}& '{play}' {args}; if ($LASTEXITCODE) {{ Read-Host 'The start failed (see above). Press Enter to close this window' }}",
            if preload { "$env:VICTORY_PRELOAD='1'; " } else { "" }
        );
        match new_console(&format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"{}\"", command.replace('"', "\\\""))) {
            Ok(()) => {
                tracing::info!(command, preload, "settings menu: restarting");
                // Ended at once: std::process::exit runs the DLLs' unloading, which with
                // Streamline loaded did not come back (a windowless leftover process).
                // SAFETY: this process, with nothing of its own left to save.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                    TerminateProcess(GetCurrentProcess(), 0);
                }
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: restart failed");
                self.note = "SAVED, BUT THE RESTART FAILED".to_owned();
            }
        }
    }

    /// The warm-up start ([`warmup_seconds`]): once the game has drawn whole
    /// scenes for that long, this exe is marked as warmed up
    /// (`VICTORY_WARMUP_MARK`) and the game starts again. The time counts
    /// from the first frame of [`SCENE_DRAWS`] draws or more, not from the
    /// start: a player who waited on the title screen ("press A", about ten
    /// draws a frame) was restarted after 20 seconds and still had the 14 fps
    /// first run after it (2026-11-27).
    fn warmup(&mut self) {
        static BEGAN: OnceLock<std::time::Instant> = OnceLock::new();
        static DONE: AtomicBool = AtomicBool::new(false);
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let Some(seconds) = warmup_seconds() else { return };
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        let ever = crate::list::draws_ever();
        let this_frame = ever.saturating_sub(LAST.swap(ever, Ordering::Relaxed));
        if BEGAN.get().is_none() && this_frame < SCENE_DRAWS {
            return;
        }
        if BEGAN.get_or_init(std::time::Instant::now).elapsed() < Duration::from_secs(seconds) {
            return;
        }
        DONE.store(true, Ordering::Relaxed);
        let mark = std::path::PathBuf::from(get("VICTORY_WARMUP_MARK"));
        let marked = mark.as_os_str().is_empty() || mark_written(&mark);
        if marked {
            tracing::info!(seconds, mark = %mark.display(), "first start of this engine build: warmed up; the game starts again");
            self.restart(false);
        } else {
            // The launcher arms a warm-up whenever no mark exists: one the
            // host could not write would have the game come back here for
            // ever, so this start goes on at its slow pace instead.
            tracing::warn!(mark = %mark.display(), "first start: the warmed mark could not be written; the game goes on, no restart");
            self.note = "WARMED UP, BUT THE MARK WOULD NOT WRITE: THIS RUN GOES ON".to_owned();
        }
    }

    /// Reads which saves `Saves` holds, keeping the one picked if it is still there.
    fn read_imports(&mut self) {
        let picked = self.imports.get(self.import_at).cloned();
        self.imports = crate::save_share::share().map(|s| crate::save_share::exports(&s)).unwrap_or_default();
        self.import_at = picked.and_then(|p| self.imports.iter().position(|n| *n == p)).unwrap_or(0);
    }

    /// Writes the game's save into a new zip in `Saves`.
    fn export_save(&mut self) {
        let (Some(data), Some(share)) = (crate::save_share::data(), crate::save_share::share()) else {
            self.note = "SAVE FOLDERS NOT KNOWN IN THIS START".to_owned();
            return;
        };
        let name = format!("save {}", crate::save_share::stamp());
        match crate::save_share::export(&data, &share, &name) {
            Ok(to) => {
                tracing::info!(to = %to.display(), "settings menu: save exported");
                self.note = format!("EXPORTED TO SAVES: {}.ZIP", shown_name(&name));
                self.read_imports();
            }
            Err(e) => {
                tracing::warn!(error = %e, share = %share.display(), "settings menu: save not exported");
                self.note = if e.kind() == std::io::ErrorKind::NotFound {
                    "NOTHING TO EXPORT: THE GAME HAS NOT SAVED YET"
                } else {
                    "EXPORT FAILED: THE GAME FOLDER CANNOT BE WRITTEN"
                }
                .to_owned();
            }
        }
    }

    /// Stages the save picked to be put in place at the next start, and starts the game again.
    fn import_save(&mut self) {
        let (Some(data), Some(share)) = (crate::save_share::data(), crate::save_share::share()) else {
            self.note = "SAVE FOLDERS NOT KNOWN IN THIS START".to_owned();
            return;
        };
        let Some(name) = self.imports.get(self.import_at).cloned() else {
            self.note = "NO SAVE TO IMPORT: PUT ONE IN SAVES FIRST".to_owned();
            return;
        };
        if let Err(e) = crate::save_share::stage(&data, &share, &name) {
            tracing::warn!(error = %e, name, "settings menu: save import not staged");
            self.note = if e.kind() == std::io::ErrorKind::NotFound {
                "IMPORT FAILED: NO SAVE IN THAT ZIP"
            } else {
                "IMPORT FAILED: THAT ZIP IS DAMAGED OR NOT A SAVE"
            }
            .to_owned();
            return;
        }
        tracing::info!(name, "settings menu: save import staged; put in place at the next start");
        if std::env::var_os("VICTORY_MENU_PLAY").is_some() {
            self.restart(false);
        } else {
            self.note = "IMPORTED: CLOSE THE GAME AND START IT AGAIN".to_owned();
        }
    }

    /// Removes the settings file: the launcher's own settings at the next start.
    fn reset(&mut self) {
        if self.coastline {
            self.values = COASTLINE_ITEMS.iter().map(|item| item.values[0].0.to_owned()).collect();
            for i in 0..self.items().len() {
                if live(&self.items()[i]) { self.apply_live(i); }
            }
            self.save();
            return;
        }
        if let Some(path) = settings_file() {
            let _ = std::fs::remove_file(path);
        }
        self.note = "RESET. PLAY DEFAULTS AT THE NEXT START".to_owned();
    }

    /// Changes a setting and saves it at once: many players changed settings and closed the
    /// menu without the save lines, and lost them. The save lines stay (and restart, preload).
    fn change_and_save(&mut self, i: usize, step: isize) {
        self.change(i, step);
        if self.save() && live(&self.items()[i]) {
            self.note = "SAVED. ON NOW".to_owned();
        }
    }

    /// A frame was presented: the keys pressed since the last one.
    pub(super) fn frame(&mut self) {
        self.warmup();
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            self.hear_binding();
            return;
        }
        for vk in pressed {
            let open = Self::open();
            // Esc in the key bindings: a wait for a key ends, else back to the settings.
            if open && vk == VK_ESCAPE && let Some(b) = self.binds.as_mut() {
                if b.waiting.take().is_none() {
                    self.binds = None;
                }
                self.note.clear();
                self.changed = true;
                continue;
            }
            // Esc in the list of saves goes back to the settings.
            if open && self.picking && vk == VK_ESCAPE {
                self.picking = false;
                self.note.clear();
                self.changed = true;
                continue;
            }
            if vk == VK_F1 || (open && vk == VK_ESCAPE) {
                crate::SETTINGS_MENU_OPEN.store(!open && vk == VK_F1, Ordering::Relaxed);
                self.note.clear();
                self.picking = false;
                self.binds = None;
                if !open {
                    self.read_imports();
                }
                self.changed = true;
                continue;
            }
            if !open {
                continue;
            }
            // Only an Enter right after the first one starts a preload or an import.
            let confirmed = self.note == CONFIRM_PRELOAD || self.note == CONFIRM_IMPORT;
            if confirmed {
                self.note.clear();
            }
            if self.picking {
                let (n, back) = (self.imports.len() + 1, self.import_at >= self.imports.len());
                match vk {
                    VK_UP => self.import_at = (self.import_at + n - 1) % n,
                    VK_DOWN => self.import_at = (self.import_at + 1) % n,
                    VK_RETURN if back => self.picking = false,
                    VK_RETURN if !confirmed => self.note = CONFIRM_IMPORT.to_owned(),
                    VK_RETURN => self.import_save(),
                    _ => {}
                }
                self.changed = true;
                continue;
            }
            if let Some(b) = self.binds.as_mut() {
                let n = binds::ROWS.len() + 1;
                let sensitivity = binds::ROWS.get(b.at).is_some_and(|(name, _)| *name == binds::SENSITIVITY);
                if b.waiting.is_none() {
                    match vk {
                        VK_UP => b.at = (b.at + n - 1) % n,
                        VK_DOWN => b.at = (b.at + 1) % n,
                        VK_RETURN if b.at == binds::ROWS.len() => self.binds = None,
                        VK_LEFT | VK_RIGHT if sensitivity => {
                            self.note = match b.sensitivity(if vk == VK_LEFT { -1 } else { 1 }) {
                                Some(v) => format!("MOUSE SENSITIVITY: {v}"),
                                None => "COULD NOT SAVE BINDINGS.INI".to_owned(),
                            };
                        }
                        VK_RETURN if !sensitivity => {
                            let label = binds::ROWS[b.at].1;
                            b.listen();
                            self.note = format!("PRESS A KEY OR MOUSE BUTTON: {label}").chars().take(COLUMNS as usize).collect();
                        }
                        _ => {}
                    }
                }
                self.changed = true;
                continue;
            }
            match vk {
                VK_UP => self.at = self.step(-1),
                VK_DOWN => self.at = self.step(1),
                VK_LEFT if self.at < self.items().len() => self.change_and_save(self.at, -1),
                VK_RIGHT if self.at < self.items().len() => self.change_and_save(self.at, 1),
                VK_RETURN if self.at < self.items().len() => self.change_and_save(self.at, 1),
                VK_RETURN => match self.at - self.items().len() {
                    0 => {
                        if self.save() {
                            self.restart(false);
                        }
                    }
                    1 => {
                        self.save();
                    }
                    PRELOAD if !confirmed => self.note = CONFIRM_PRELOAD.to_owned(),
                    PRELOAD => {
                        if self.save() {
                            self.restart(true);
                        }
                    }
                    3 => self.reset(),
                    EXPORT => self.export_save(),
                    IMPORT => {
                        self.read_imports();
                        self.import_at = 0;
                        self.picking = true;
                    }
                    BINDS => match binds::Binds::open() {
                        Some(b) => {
                            self.binds = Some(b);
                            self.note.clear();
                        }
                        None => BINDS_OFF.clone_into(&mut self.note),
                    },
                    _ => crate::SETTINGS_MENU_OPEN.store(false, Ordering::Relaxed),
                },
                _ => {}
            }
            self.changed = true;
        }
        self.hear_binding();
    }

    /// Records the copy of the box onto `back` (in the copy-destination state).
    pub(super) fn draw(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        if self.failed {
            return;
        }
        // Closed: the frame-rate line in the top left corner, if it is wanted and there is a rate.
        let open = Self::open();
        let line = if open { None } else { fps_line() };
        if !open && line.is_none() {
            return;
        }
        // Our own copies are not part of a recorded frame (the recorder is in diagnostics builds).
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let layout = paint::Layout::fit(width, height);
        let scale = if open { layout.scale } else { (height / 540).max(1) };
        let dimensions = if open { layout.pixels() } else { ((COLUMNS * CELL.0 + 2 * RIM) * scale, (CELL.1 + 2 * RIM) * scale) };
        let selected_buffers = if open { &mut self.buffers } else { &mut self.fps_buffers };
        if selected_buffers.as_ref().is_none_or(|b| (b.format, b.scale, b.dimensions) != (format, scale, dimensions)) {
            // Earlier lists retain the old card until their GPU work has
            // completed. Replacing these owners releases retired resources
            // normally instead of leaking every previous size and format.
            *selected_buffers = Buffers::new(host, format, scale, dimensions);
            self.failed = selected_buffers.is_none();
            self.changed = true;
        }
        if self.painted != line {
            self.painted = line.clone();
            self.changed = true;
        }
        let screen = (open && self.changed).then(|| self.screen());
        let fps = if self.changed { line.clone() } else { None };
        let selected_buffers = if open { &mut self.buffers } else { &mut self.fps_buffers };
        let Some(buffers) = selected_buffers else { return };
        if let Some(screen) = screen {
            if !buffers.write_panel(list, &screen, layout) { return; }
            self.changed = false;
        } else if let Some(fps) = fps {
            if !buffers.write(list, &[fps]) { return; }
            self.changed = false;
        }
        // The whole box in the middle, or of it the first line's part in the corner.
        let (w, h) = match &line {
            Some(l) => ((l.len().min(COLUMNS as usize) as u32 * CELL.0 + 2 * RIM) * scale, (CELL.1 + 2 * RIM) * scale),
            None => dimensions,
        };
        let (w, h) = (w.min(width), h.min(height));
        let (x, y) = if line.is_some() { (0, 0) } else { ((width - w) / 2, (height - h) / 2) };
        // Also retain an unchanged card: a resize can replace its menu owner
        // before this present's copy has executed.
        list.keep(&buffers.card);
        let list = &list.list;
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: dimensions.0, Height: dimensions.1, Depth: 1, RowPitch: buffers.pitch },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
            list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
        }
    }
}

/// The mouse and keyboard bindings (`bindings.ini`, F1's MOUSE AND KEYBOARD) as KEY BINDINGS
/// edits them: a line's keys replaced by the one pressed, written at once.
mod binds {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering::Relaxed;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    pub(super) const SENSITIVITY: &str = "Sensitivity";
    /// The name in the file, and on the line.
    pub(super) const ROWS: [(&str, &str); 21] = [
        ("MoveUp", "MOVE FORWARD"),
        ("MoveDown", "MOVE BACK"),
        ("MoveLeft", "MOVE LEFT"),
        ("MoveRight", "MOVE RIGHT"),
        ("RT", "RT (SHOOT, ACCELERATE)"),
        ("LT", "LT (AIM, BRAKE)"),
        ("A", "A (CONFIRM)"),
        ("B", "B (BACK)"),
        ("X", "X"),
        ("Y", "Y (CAR IN OR OUT)"),
        ("LB", "LB"),
        ("RB", "RB"),
        ("LS", "LEFT STICK CLICK"),
        ("RS", "RIGHT STICK CLICK"),
        ("Menu", "MENU"),
        ("View", "VIEW"),
        ("DpadUp", "D-PAD UP"),
        ("DpadDown", "D-PAD DOWN"),
        ("DpadLeft", "D-PAD LEFT"),
        ("DpadRight", "D-PAD RIGHT"),
        (SENSITIVITY, "MOUSE SENSITIVITY"),
    ];

    pub(super) struct Binds {
        file: PathBuf,
        text: String,
        pub(super) at: usize,
        /// Waiting for a key: what was held when the wait began (it must be let go first).
        pub(super) waiting: Option<[bool; 256]>,
    }

    impl Binds {
        /// The file the game was started with (VICTORY_MNK_BINDINGS), if any.
        pub(super) fn open() -> Option<Binds> {
            let file = PathBuf::from(std::env::var_os("VICTORY_MNK_BINDINGS")?);
            let text = std::fs::read_to_string(&file).ok()?;
            Some(Binds { file, text, at: 0, waiting: None })
        }

        #[cfg(test)]
        pub(super) fn of(text: &str) -> Binds {
            Binds { file: PathBuf::new(), text: text.to_owned(), at: 0, waiting: None }
        }

        /// What the file sets `name` to, upper case ("" if nothing).
        pub(super) fn value(&self, name: &str) -> String {
            self.text.lines().find_map(|l| setting(l, name)).map(|v| v.trim().to_ascii_uppercase()).unwrap_or_default()
        }

        /// `name` set to `value` (its first line replaced, others of it dropped), written.
        pub(super) fn set(&mut self, name: &str, value: &str) -> bool {
            self.text = with(&self.text, name, value);
            let written = std::fs::write(&self.file, &self.text).is_ok();
            if written {
                crate::MNK_BINDINGS_CHANGED.fetch_add(1, Relaxed);
            }
            written
        }

        /// The sensitivity a step up or down (0.015 each), written; the new value.
        pub(super) fn sensitivity(&mut self, step: isize) -> Option<String> {
            let now = self.value(SENSITIVITY).parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.135);
            let next = format!("{:.3}", (now + 0.015 * step as f32).clamp(0.015, 1.5));
            self.set(SENSITIVITY, &next).then_some(next)
        }

        pub(super) fn listen(&mut self) {
            self.waiting = Some(held());
        }

        /// While waiting: a key or mouse button pressed since (not Esc, which cancels, nor F1).
        pub(super) fn heard(&mut self) -> Option<u8> {
            let was = self.waiting.as_mut()?;
            let now = held();
            let key = (1..255).find(|&vk| now[vk] && !was[vk] && !matches!(vk, 0x1B | 0x70)).map(|vk| vk as u8);
            *was = now;
            if key.is_some() {
                self.waiting = None;
            }
            key
        }
    }

    fn held() -> [bool; 256] {
        let mut down = [false; 256];
        for (vk, d) in down.iter_mut().enumerate().skip(1).take(254) {
            // SAFETY: a plain query.
            *d = unsafe { GetAsyncKeyState(vk as i32) } < 0;
        }
        down
    }

    /// The value of a `name = value` line (case aside), comments cut.
    fn setting<'a>(line: &'a str, name: &str) -> Option<&'a str> {
        let (k, v) = line.split('#').next()?.split_once('=')?;
        k.trim().eq_ignore_ascii_case(name).then_some(v)
    }

    fn with(text: &str, name: &str, value: &str) -> String {
        let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut out: Vec<String> = Vec::new();
        let mut done = false;
        for line in text.lines() {
            if setting(line, name).is_some() {
                if !done {
                    out.push(format!("{name} = {value}"));
                    done = true;
                }
                continue;
            }
            out.push(line.to_owned());
        }
        if !done {
            out.push(format!("{name} = {value}"));
        }
        out.join(end) + end
    }

    /// A key as the bindings file names it (what the input module reads).
    pub(super) fn name(vk: u8) -> String {
        match vk {
            b'A'..=b'Z' | b'0'..=b'9' => (vk as char).to_string(),
            1 => "Mouse1".into(),
            2 => "Mouse2".into(),
            4 => "Mouse3".into(),
            5 => "Mouse4".into(),
            6 => "Mouse5".into(),
            8 => "Backspace".into(),
            9 => "Tab".into(),
            13 => "Enter".into(),
            16 => "Shift".into(),
            17 => "Ctrl".into(),
            18 => "Alt".into(),
            32 => "Space".into(),
            37 => "Left".into(),
            38 => "Up".into(),
            39 => "Right".into(),
            40 => "Down".into(),
            _ => format!("0x{vk:02X}"),
        }
    }

    #[cfg(test)]
    pub(super) fn edited(text: &str, name: &str, value: &str) -> String {
        with(text, name, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Queue more repaints than the old four-upload ring could hold, retire
    /// each size before submission, then check every intermediate image on
    /// the GPU. Missing-device execution is a failure in this explicit gate.
    #[test]
    #[ignore = "requires D3D12; run explicitly with --features diagnostics and --ignored"]
    fn menu_repaints_and_resizes_keep_pending_pixels() {
        const TEST: &str = "host::menu::tests::menu_repaints_and_resizes_keep_pending_pixels";
        const CHILD: &str = "VICTORY_TEST_MENU_LIFETIME";
        assert!(cfg!(feature = "diagnostics"), "the menu GPU fixture needs --features diagnostics");
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
                .args([TEST, "--ignored", "--exact", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("VICTORY_D3D12_WARP", "1")
                .env("VICTORY_THIN", "0")
                .output()
                .expect("launch isolated menu GPU fixture");
            print!("{}", String::from_utf8_lossy(&output.stdout));
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            assert!(output.status.success(), "menu GPU fixture failed: {}", output.status);
            return;
        }

        let host = crate::host::host().expect("required D3D12 device unavailable; menu GPU validation did not run");
        let list = host.new_list().expect("menu upload list");
        // Occupy the first scratch slice so the first repaint must use a
        // nonzero resource-relative offset. A GPU virtual address is never
        // a valid CopyBufferRegion offset, even for the first slice.
        let (_, prefix, _) = list.scratch_at(257).expect("menu scratch prefix");
        assert_eq!(prefix, 0);
        let cases = [
            (DXGI_FORMAT_R8G8B8A8_UNORM, (64, 8)),
            (DXGI_FORMAT_B8G8R8A8_UNORM, (80, 5)),
            (DXGI_FORMAT_R16G16B16A16_FLOAT, (32, 12)),
            (DXGI_FORMAT_R10G10B10A2_UNORM, (32, 6)),
        ];
        const REPAINTS: usize = 8;
        let total: usize = cases.iter().map(|(format, (width, height))| {
            (*width as usize * colours(*format).unwrap()[0].len()).next_multiple_of(256) * *height as usize * REPAINTS
        }).sum();
        let readback = host.read_back_buffer(total as u64).expect("menu readback");
        let mut expected = Vec::with_capacity(total);
        for (case, (format, dimensions)) in cases.into_iter().enumerate() {
            let mut buffers = Buffers::new(host, format, 1, dimensions).expect("menu card");
            let size = buffers.pitch as usize * dimensions.1 as usize;
            for generation in 0..REPAINTS {
                let pixels: Vec<u8> = (0..size).map(|i| (case * 43 + generation * 11 + i % 29) as u8).collect();
                assert!(buffers.upload(&list, &pixels), "menu staging allocation");
                // SAFETY: both buffers are live, correctly sized and in
                // copy source/destination states. Submission follows below.
                unsafe {
                    list.list.CopyBufferRegion(&readback, expected.len() as u64, &buffers.card, 0, size as u64);
                }
                expected.extend(pixels);
            }
            // This is the resize: release the menu's ownership while its
            // previous eight draws still await GPU submission.
            drop(buffers);
        }
        assert_eq!(expected.len(), total);
        assert_eq!(list.deferred().kept.len(), cases.len() * REPAINTS);
        list.close();
        host.execute_sync_internal(&list);
        let range = D3D12_RANGE { Begin: 0, End: total };
        let mut data = std::ptr::null_mut();
        // SAFETY: the synchronous completion above makes the entire private
        // readback available; unmap before any comparison can panic.
        let actual = unsafe {
            host.device.GetDeviceRemovedReason().expect("menu device remains valid");
            readback.Map(0, Some(&range), Some(&mut data)).expect("map menu readback");
            let actual = std::slice::from_raw_parts(data.cast::<u8>(), total).to_vec();
            readback.Unmap(0, Some(&D3D12_RANGE::default()));
            actual
        };
        assert_eq!(actual, expected, "a queued menu repaint was overwritten or lost across resize");
        list.reset();
        assert!(list.deferred().kept.is_empty(), "completed menu cards remain retained after reset");
        list.close();
        eprintln!("menu GPU readback: {} queued repaints across {} sizes/formats, all exact; retired owners released at reset", REPAINTS * cases.len(), cases.len());
    }

    #[test]
    fn coastline_settings_handoff_is_strict_and_keeps_custom_fps() {
        let mut values: Vec<String> = COASTLINE_ITEMS.iter().map(|item| item.values[0].0.to_owned()).collect();
        let revision = "0123456789abcdef0123456789abcdef";
        values[0] = "1440p".to_owned();
        values[2] = "137".to_owned();
        let text = coastline_settings_text(&values, revision, "1080p").unwrap();
        assert_eq!(text, format!("COASTLINE_MENU_V1\r\nRevision={revision}\r\nProfile=1080p\r\nResolution=1440p\r\nAutomaticDlss=1\r\nLowMemory=1\r\nFpsLimit=137\r\nMouseKeyboard=0\r\nShowFps=1\r\nShowStats=0\r\n"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("menu-settings-v1.txt");
        write_coastline_settings(&path, "previous request").unwrap();
        write_coastline_settings(&path, &text).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        for fps in ["29", "241", "1000", " 61", "60\nVICTORY_MENU_PLAY=bad"] {
            values[2] = fps.to_owned();
            assert!(coastline_settings_text(&values, revision, "1080p").is_err());
        }
        values[2] = "61".to_owned();
        assert!(coastline_settings_text(&values, "bad revision", "1080p").is_err());
        assert!(coastline_settings_text(&values, revision, "other-profile").is_err());
        values[1] = "quality".to_owned();
        assert!(coastline_settings_text(&values, revision, "1080p").is_err());
    }

    #[test]
    fn coastline_menu_shows_actual_fps_and_separates_live_from_restart() {
        let values: Vec<String> = COASTLINE_ITEMS.iter().map(|item| item.values[0].0.to_owned()).collect();
        let mut menu = Menu { coastline: true, started: values.clone(), values, at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        assert_eq!(menu.items().len(), 7);
        assert!(!menu.items().iter().any(|item| matches!(item.var, MFG | FRAMEGEN | "VICTORY_BVH_BUILDER")));
        let fps = menu.items().iter().position(|item| item.var == "VICTORY_MENU_FPS").unwrap();
        for value in ["61", "137"] {
            menu.values[fps] = value.to_owned();
            assert!(menu.lines().iter().any(|line| line.contains("FRAME RATE CAP") && line.contains(value) && line.contains("RESTART")));
        }
        menu.change(fps, 1);
        assert_eq!(menu.values[fps], "138");
        assert_eq!(menu.started[fps], "60");
        menu.values[fps] = "240".to_owned(); menu.change(fps, 1);
        assert_eq!(menu.values[fps], "240");
        for row in menu.rows() {
            menu.at = row;
            for line in menu.lines() {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                for c in line.bytes() {
                    assert_ne!(glyph(c), glyph(b'#'), "unsupported character {:?} in {line}", char::from(c));
                }
            }
        }
        assert!(menu.lines().iter().any(|line| line.contains("FPS AT THE TOP") && line.contains("LIVE")));
    }

    #[test]
    fn coastline_redesigned_panel_preserves_values_selection_and_actions() {
        let values: Vec<String> = COASTLINE_ITEMS.iter().map(|item| item.values[0].0.to_owned()).collect();
        let mut menu = Menu { coastline: true, started: values.clone(), values, at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.values[2] = "137".to_owned();
        for selected in 0..COASTLINE_ITEMS.len() + ACTIONS.len() {
            menu.at = selected;
            let panel = menu.screen();
            assert_eq!(panel.rows.len(), 15);
            assert_eq!(panel.rows.iter().filter(|row| row.selected).count(), 1);
            assert!(panel.rows[selected].selected);
            assert_eq!(panel.rows[2].value, "137");
            assert!(panel.rows[2].changed);
            assert_eq!(panel.rows[2].badge, paint::Badge::Restart);
            assert_eq!(panel.rows[5].badge, paint::Badge::Live);
            assert_eq!(panel.rows[7].label, "SAVE AND RESTART");
            assert_eq!(panel.rows[7 + PRELOAD].label, "PREPARE SHADERS");
            assert_eq!(panel.rows[7 + IMPORT].label, "IMPORT SAVE");
            assert_eq!(panel.rows[7 + BINDS].label, "KEY BINDINGS");
            assert_eq!(panel.rows[14].label, "BACK TO GAME");
            for text in std::iter::once(panel.subtitle.as_str()).chain(panel.detail.iter().map(String::as_str)).chain(std::iter::once(panel.note.as_str())).chain(std::iter::once(panel.help)) {
                assert!(text.bytes().all(|c| glyph(c.to_ascii_uppercase()) != glyph(b'#')), "unsupported character in {text}");
            }
        }
        menu.picking = true;
        menu.imports = vec!["save 2026-12-01.zip".to_owned()];
        menu.import_at = 1;
        let panel = menu.screen();
        assert_eq!(panel.title, "IMPORT SAVE");
        assert_eq!(panel.rows.len(), 2);
        assert!(panel.rows[1].selected);
        assert_eq!(panel.rows[1].label, "BACK TO SETTINGS");
        menu.picking = false;
        let mut bindings = binds::Binds::of("Sensitivity = 0.135\nMoveUp = W\n");
        bindings.at = 20;
        menu.binds = Some(bindings);
        let panel = menu.screen();
        assert_eq!(panel.title, "KEY BINDINGS");
        assert_eq!(panel.rows.len(), 22);
        assert_eq!(panel.rows[20].value, "0.135");
        assert!(panel.rows[20].selected);
    }

    #[test]
    fn coastline_restart_arguments_keep_identity_and_force_full_preparation() {
        let launcher = std::path::Path::new("C:\\Coastline & user's folder\\Coastline.exe");
        let home = std::path::Path::new("C:\\Profiles & user's folder\\Coastline");
        let revision = "0123456789abcdef0123456789abcdef";
        let token = "abcdef0123456789abcdef0123456789";
        for (all, mode) in [(false, "play"), (true, "all")] {
            let command = coastline_restart_command(launcher, home, 123, 456, revision, token, all).unwrap();
            assert_eq!(command.get_program(), launcher.as_os_str());
            let args: Vec<_> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
            assert_eq!(args, ["--profile-dir", home.to_str().unwrap(), "--restart-engine", "123", "456", revision, token, mode]);
        }
        assert!(coastline_restart_command(std::path::Path::new("C:\\Windows\\powershell.exe"), home, 123, 456, revision, token, true).is_err());
        assert!(coastline_restart_command(launcher, std::path::Path::new("relative"), 123, 456, revision, token, true).is_err());
        assert!(coastline_restart_command(launcher, home, 0, 456, revision, token, true).is_err());
        assert!(coastline_restart_command(launcher, home, 123, 456, "bad", token, true).is_err());
    }

    /// A mark that lands ends the warm-up; one that cannot (here, beside a
    /// file of the same name) does not: the launcher arms a new warm-up
    /// whenever no mark exists, and a restart without one would come back
    /// here for ever.
    #[test]
    fn a_mark_that_cannot_be_written_does_not_end_the_warm_up() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("a file");
        std::fs::write(&blocked, b"not a folder").unwrap();
        assert!(mark_written(&dir.path().join("warmed").join("mark")));
        assert!(!mark_written(&blocked.join("mark")));
    }

    #[test]
    fn a_change_is_saved_at_once_however_the_game_was_started() {
        let home = std::env::temp_dir().join(format!("victory-menu-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // SAFETY: no other test in this crate reads these two.
        unsafe {
            std::env::remove_var("VICTORY_MENU_FILE");
            std::env::set_var("VICTORY_HOME", &home);
        }
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.started = menu.values.clone();
        let dlss = ITEMS.iter().position(|i| i.var == "VICTORY_MENU_DLSS").expect("in the menu");
        menu.change_and_save(dlss, 1);
        let text = std::fs::read_to_string(home.join("victory-settings.txt")).expect("saved without a save line");
        assert!(text.contains("VICTORY_MENU_DLSS=quality"), "{text}");
        assert_eq!(menu.note, "SAVED. APPLIES WHEN COASTLINE STARTS THE GAME");
        // Every note fits the box and has its letters.
        for note in [menu.note.as_str(), "SAVED. ON NOW", "SAVED. APPLIES AT THE NEXT START", "NO FOLDER FOR THE SETTINGS FILE"] {
            assert!(note.len() <= COLUMNS as usize, "{note}");
            assert!(note.bytes().all(|c| glyph(c) != glyph(b'#')), "{note}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn every_line_fits_and_every_character_has_a_picture() {
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.started = menu.values.clone();
        for at in 0..ITEMS.len() + ACTIONS.len() {
            menu.at = at;
            for line in menu.lines() {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                for c in line.bytes() {
                    assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{line}: {}", c as char);
                }
            }
        }
    }

    #[test]
    fn the_link_is_always_right_under_the_note() {
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.started = menu.values.clone();
        for note in ["", "SAVED"] {
            menu.note = note.to_owned();
            for at in 0..ITEMS.len() + ACTIONS.len() {
                menu.at = at;
                let lines = menu.lines();
                assert_eq!(lines.len(), LINES as usize);
                let n = lines.len();
                assert!(lines[n - 2].starts_with("* = CHANGED") || lines[n - 2] == note, "{}", lines[n - 2]);
                assert_eq!(lines[n - 1], REPO);
                // What a preload costs, and what MFG Unlocker is, is said while it is picked, and only then.
                let about = &lines[n - 5..n - 2];
                if at == ITEMS.len() + PRELOAD {
                    assert_eq!(about, ABOUT_PRELOAD);
                } else if at == ITEMS.len() + EXPORT {
                    assert_eq!(about, ABOUT_EXPORT);
                } else if at == ITEMS.len() + IMPORT {
                    assert_eq!(about, ABOUT_IMPORT);
                } else if at < ITEMS.len() && ITEMS[at].var == MFG {
                    assert_eq!(about, ABOUT_MFG);
                } else if at < ITEMS.len() && ITEMS[at].var == S_RES {
                    assert_eq!(about, ABOUT_S_RES);
                } else {
                    assert!(about.iter().all(String::is_empty), "{about:?}");
                }
            }
        }
        assert_eq!(ACTIONS[PRELOAD], "PRELOAD SHADERS (RESTARTS THE GAME)");
        assert!(CONFIRM_PRELOAD.len() <= COLUMNS as usize);
        assert_eq!(ACTIONS[EXPORT], "EXPORT SAVE (TO SAVES IN THE GAME FOLDER)");
        assert_eq!(ACTIONS[IMPORT], "IMPORT SAVE (PICK FROM SAVES)");
        let pick = [PICK_TITLE, PICK_HELP, PICK_NONE, PICK_BACK, CONFIRM_IMPORT, "IMPORT FAILED: THAT ZIP IS DAMAGED OR NOT A SAVE"];
        for line in ABOUT_EXPORT.iter().chain(&ABOUT_IMPORT).chain(&ABOUT_PICK).chain(&pick) {
            assert!(line.len() <= COLUMNS as usize, "{line}");
            assert!(line.bytes().all(|c| glyph(c) != glyph(b'#')), "{line}");
        }
        assert!(ABOUT_MFG.iter().all(|l| l.len() <= COLUMNS as usize));
        for line in ABOUT_NO_DLSS {
            assert!(line.len() <= COLUMNS as usize && line.bytes().all(|c| glyph(c) != glyph(b'#')), "{line}");
        }
        // DLSS picked on where NVIDIA's files are missing (no VICTORY_STREAMLINE_DIR in tests): said so.
        let dlss = ITEMS.iter().position(|i| i.var == DLSS).expect("in the menu");
        menu.at = dlss;
        menu.values[dlss] = "quality".to_owned();
        let lines = menu.lines();
        assert_eq!(&lines[lines.len() - 5..lines.len() - 2], ABOUT_NO_DLSS);
        menu.values[dlss] = "off".to_owned();
        let lines = menu.lines();
        assert!(lines[lines.len() - 5..lines.len() - 2].iter().all(String::is_empty));
        assert_eq!(ITEMS.iter().filter(|i| i.var == MFG).count(), 1);
        // Frame generation turned on in a run started without it (no Streamline in tests): a
        // restart is required, and the menu says so; OFF needs no word.
        for line in ABOUT_FRAMEGEN_RESTART {
            assert!(line.len() <= COLUMNS as usize && line.bytes().all(|c| glyph(c) != glyph(b'#')), "{line}");
        }
        let fg = ITEMS.iter().position(|i| i.var == FRAMEGEN).expect("in the menu");
        menu.at = fg;
        menu.values[fg] = "0".to_owned();
        menu.change(fg, 1);
        assert_eq!(menu.values[fg], "2");
        assert_eq!(menu.note, "RESTART REQUIRED TO ENABLE FRAME GENERATION");
        let lines = menu.lines();
        assert_eq!(&lines[lines.len() - 5..lines.len() - 2], ABOUT_FRAMEGEN_RESTART);
        menu.change(fg, -1);
        assert!(menu.note.is_empty());
        let lines = menu.lines();
        assert!(lines[lines.len() - 5..lines.len() - 2].iter().all(String::is_empty));
    }

    #[test]
    fn the_picture_line_is_the_consoles() {
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.started = menu.values.clone();
        let at = |var: &str| ITEMS.iter().position(|i| i.var == var).expect("in the menu");
        let (console, x, s, dlss) = (at(CONSOLE), at(X_RES), at(S_RES), at(DLSS));
        let shown = |menu: &Menu, label: &str| menu.lines().iter().any(|l| l.contains(label));
        "series-x".clone_into(&mut menu.values[console]);
        assert!(shown(&menu, "SERIES X PICTURE") && !shown(&menu, "SERIES S PICTURE"));
        // down from the console: the Series X line, never the hidden one
        menu.at = console;
        assert_eq!(menu.step(1), x);
        assert!(!menu.rows().contains(&s));
        "series-s".clone_into(&mut menu.values[console]);
        assert!(shown(&menu, "SERIES S PICTURE") && !shown(&menu, "SERIES X PICTURE"));
        assert_eq!(menu.step(1), s);
        assert_eq!(menu.step(-1), console - 1);
        // the size and DLSS's mode follow each other on Series S
        "quality".clone_into(&mut menu.values[dlss]);
        "720".clone_into(&mut menu.values[s]);
        menu.change(s, 1);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("626", "balanced"));
        menu.change(s, 1);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("540", "performance"));
        menu.change(dlss, -2);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("720", "quality"));
        // DLSS off is 720, and 720 leaves it off; another size turns DLSS on at its mode
        menu.change(dlss, -1);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("720", "off"));
        menu.change(s, -1);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("1080", "dlaa"));
        "off".clone_into(&mut menu.values[dlss]);
        "626".clone_into(&mut menu.values[s]);
        menu.change(s, -1);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("720", "off"));
        menu.change(s, 2);
        assert_eq!((menu.values[s].as_str(), menu.values[dlss].as_str()), ("540", "performance"));
        menu.at = s;
        assert_eq!(&menu.lines()[menu.lines().len() - 5..menu.lines().len() - 2], ABOUT_S_RES);
        for line in ABOUT_S_RES {
            assert!(line.len() <= COLUMNS as usize && line.bytes().all(|b| glyph(b) != glyph(b'#') || b == b'#'), "{line}");
        }
    }

    #[test]
    fn key_bindings_are_shown_and_written() {
        let text = "# keys\r\nSensitivity = 0.135\r\nRT = Mouse1\r\nY = F # car\r\nY = G\r\n";
        let edited = binds::edited(text, "Y", "E");
        assert_eq!(edited, "# keys\r\nSensitivity = 0.135\r\nRT = Mouse1\r\nY = E\r\n");
        assert!(binds::edited("A = Shift\n", "LB", "Tab").ends_with("LB = Tab\n"));
        let b = binds::Binds::of(&edited);
        assert_eq!((b.value("rt").as_str(), b.value("Y").as_str(), b.value("LB").as_str()), ("MOUSE1", "E", ""));
        assert_eq!((binds::name(b'W'), binds::name(1), binds::name(0xA2)), ("W".to_owned(), "Mouse1".to_owned(), "0xA2".to_owned()));
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: Some(b) };
        menu.started = menu.values.clone();
        let mut fixed = [BINDS_TITLE, BINDS_HELP, BINDS_BACK, BINDS_OFF, "COULD NOT SAVE BINDINGS.INI", "MOUSE SENSITIVITY: 0.150"].map(str::to_owned).to_vec();
        fixed.extend(binds::ROWS.iter().map(|(_, l)| format!("PRESS A KEY OR MOUSE BUTTON: {l}")));
        for at in 0..=binds::ROWS.len() {
            menu.binds.as_mut().expect("shown").at = at;
            let lines = menu.lines();
            assert_eq!(lines.len(), 3 + ROWS + 1 + 3 + 2);
            assert_eq!(&lines[lines.len() - 5..lines.len() - 2], ABOUT_BINDS);
            assert!(lines.iter().any(|l| l.starts_with('>')));
            fixed.extend(lines);
        }
        for line in fixed.iter().map(String::as_str).chain(ABOUT_BINDS) {
            assert!(line.len() <= COLUMNS as usize, "{line}");
            for c in line.bytes() {
                assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{line}: {}", c as char);
            }
        }
    }

    #[test]
    fn values_cycle_both_ways() {
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|i| i.values[0].0.to_owned()).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: Vec::new(), import_at: 0, picking: false, binds: None };
        menu.started = menu.values.clone();
        let n = ITEMS[0].values.len();
        for _ in 0..n {
            menu.change(0, 1);
        }
        assert_eq!(menu.values[0], ITEMS[0].values[0].0);
        menu.change(0, -1);
        assert_eq!(menu.values[0], ITEMS[0].values[n - 1].0);
    }

    #[test]
    fn a_shared_save_name_is_shown_in_letters_the_menu_has() {
        let names = vec!["save 2026-11-27 23-45-10.zip".to_owned(), "Jason's boat ~ 100% [\u{e9}] and a very long name that goes on and on.zip".to_owned()];
        let mut menu = Menu { coastline: false, values: ITEMS.iter().map(|_| String::new()).collect(), started: Vec::new(), at: ITEMS.len() + IMPORT, note: String::new(), changed: false, painted: None, buffers: None, fps_buffers: None, failed: false, imports: names, import_at: 0, picking: true, binds: None };
        menu.started = menu.values.clone();
        let check = |menu: &Menu| {
            let lines = menu.lines();
            assert_eq!(lines.len(), LINES as usize);
            assert_eq!(lines[lines.len() - 1], REPO);
            assert_eq!(&lines[lines.len() - 5..lines.len() - 2], ABOUT_PICK);
            for line in &lines {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                assert!(line.bytes().all(|c| glyph(c.to_ascii_uppercase()) != glyph(b'#')), "{line}");
            }
            lines
        };
        let lines = check(&menu);
        assert!(lines.iter().any(|l| l == "> SAVE 2026-11-27 23-45-10.ZIP"), "{lines:?}");
        assert!(lines.iter().any(|l| l == &format!("  {PICK_BACK}")), "{lines:?}");
        menu.import_at = 1;
        check(&menu);
        menu.import_at = 2;
        assert!(check(&menu).iter().any(|l| l == &format!("> {PICK_BACK}")));
        // Many saves: the list scrolls and the box keeps its size.
        menu.imports = (0..50).map(|i| format!("save {i}.zip")).collect();
        for at in [0, 25, 49, 50] {
            menu.import_at = at;
            let lines = check(&menu);
            let picked = if at == 50 { format!("> {PICK_BACK}") } else { format!("> SAVE {at}.ZIP") };
            assert!(lines.contains(&picked), "{at}: {lines:?}");
        }
        menu.imports.clear();
        menu.import_at = 0;
        let lines = check(&menu);
        assert!(lines.iter().any(|l| l == PICK_NONE));
        assert!(lines.iter().any(|l| l == &format!("> {PICK_BACK}")));
    }
}

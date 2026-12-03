COASTLINE EMULATOR — PREVIEW 15

The reflection fallback verifies its scene-depth descriptor before reading
it and preserves the luminance limit of an existing reflection sample.
Startup pipeline preparation saves completed work before its deadline.

The renderer preserves packed lighting writes across the audited passes.
First-time texture uploads keep moving during retries, and draws waiting
on a new pipeline take priority over speculative preparation.

FinalGather uses two bounded dispatches on NVIDIA and Intel when a 1440p
tile list exceeds the host dispatch limit. The first gather pass initializes
its two contribution targets before the room is lit. Normal Play prepares
compatible learned pipelines, and verified cache hits use a separate load
queue from compilation. Repeated draw blockers gain priority automatically.

Use Settings > Game tests to open game-tests.ini. The options take effect on
the next launch. See GAME-TESTS.txt for same-save comparisons for in-game
shadows, streamed textures, pipeline scheduling and memory. Turn on
Screenshots=1 and press F10 in the game to save the next rendered frame.

This preview limits idle upload storage and retires queued texture work for
destroyed descriptor heaps. Shader preparation uses previous opening stalls
to prioritize compatible pipelines. The engine's experimental manual warm
mode enables persistent workers with VICTORY_WARM_PERSISTENT=1.
BUILD-INFO.txt and package-manifest.json identify the exact source and binaries
in a generated experimental package. The validation/ directory contains the
Windows test results. Hardware gameplay and visual parity still need testing.

PORTWATCH PREVIEW 6 - 2 DECEMBER 2026
Shader workers seek directly to their assigned catalogue records.
Large GPU copy batches use a byte-range index to preserve dependencies.
Concurrent allocations can share a GPU mapping barrier.

PORTWATCH PREVIEW 5 - 2 DECEMBER 2026
Repeat shader scans reuse a local index of source ranges. New and changed
files are searched, and found shaders are checked against the current cache.
Settings can force a full rescan and offers 6 and 8 compiler workers.
The F1 menu has a coastal dusk design and clearer keyboard prompts.

PORTWATCH PREVIEW 4 - 2 DECEMBER 2026
The diffuse lighting resolve can use the depth plane of the same texture
and mip range when its usual input points to stencil.

PORTWATCH PREVIEW 3 - 2 DECEMBER 2026
Shared descriptor slots keep the previous compatible texture until a pooled
replacement has a valid completed upload. Sharper mip chains become visible
after their upload. The engine skips a redundant barrier on ordinary committed
texture uploads. BUILD-INFO.txt lists the hardware and software tests.

PORTWATCH PREVIEW 2 - 2 DECEMBER 2026
Texture bakes keep every pending write covered. Idle CPU snapshots are bounded
under memory pressure. Shader preparation can fall back immediately when its
static-sampler cache path cannot be opened. Use engine\CoastlineEngine.exe
check-write-watch to check the host's page tracking without loading a title.
See CHANGELOG.txt for details.

PORTWATCH PREVIEW 1 - 2 DECEMBER 2026
Ordinary Play can defer a final stalled pipeline after 30 seconds once all
worker batches have been assigned. It remains eligible for compilation in
gameplay or on the next preparation pass. Explicit full preparation keeps
the regular watchdog. Under memory pressure the engine limits new speculative
texture upload allocations. Released address-based GPU copies return their
local-VRAM reservation so later copies can reuse the budget.

CONSOLIDATED UPDATE - 1 DECEMBER 2026
This package combines the unfinished rendering, memory, runtime, shader-worker
and F1 menu changes. Highlights:
- Updated texture data is published for the correct descriptor. Failed
  conversions preserve the last image accepted in the current staging
  allocation and remain retryable after that allocation is released.
- New sparse mapping/write events refresh immediately instead of waiting for
  the ordinary polling interval.
- Bounded texture-decoding scratch, compact committed mip copies, a shared
  callback timer and pressure-aware runtime compilation reduce avoidable memory
  and thread allocation. Low-memory mode and two preparation workers remain the
  defaults. Practical 16 GB system-RAM compatibility still needs a gameplay run.
- Correct console mesh-dispatch dimensions and reject non-finite fog-scattering
  cells while keeping finite values unchanged.
- Preserve pending pipeline catalogue records after disk errors and report the
  actual executable, working directory and source revision on worker failures.
- Redesigned F1 panel with buffer lifetimes tied to GPU completion; repeated
  repainting and resizing no longer retain every old panel buffer.

Close the emulator before updating. Extract all files, including the engine
folder. To preserve the driver's executable-path cache, use your existing
installation location. Keep %LOCALAPPDATA%\Coastline; do not delete its cache.
Open Coastline.exe, leave Low memory enabled, then use Settings -> Scan game
files and prepare shaders. Two workers are the starting setting for 16 GB RAM.
One worker remains available if preparation uses too much memory; four workers
are still selectable. Finished compatible work is retained between passes.

The reported pickup squares, distant roof loading and indoor shadows still need
comparison in the same game scenes. This update includes relevant corrections
and better diagnostics; the package's automated fixtures are not a game capture.
If an issue remains, use Settings -> Open logs and retain that session's engine
log, rendering-health CSV and shader-preparation log. CHANGELOG.txt describes
the full batch, and BUILD-INFO.txt records what this particular build validated.

The rendering changes address three specific faults:
- Valid zero-filled texture updates no longer retain an older image merely
  because the new pixels are zero; unreadable memory is handled separately.
- Partial-channel texture stores map packed source values to the right channels,
  including half-precision values and zero-filled omitted channels.
- Statically proven constant-trip shader loops can use their required iteration
  count, up to 4,096, instead of being cut off by the ordinary pixel-stage cap.
  Unproven loops and explicit user overrides keep their existing limits.
Rendering-health CSV observations help locate remaining fallback paths. This is
not a full ray-tracing implementation or a measured visual-parity release.

Extract the whole ZIP to a folder, then open Coastline.exe.
Press Play story and choose game_scarlett_master.exe from your own local game
folder. Coastline remembers that location. It never copies the game into the
package. Multiplayer is a disabled Coming soon placeholder, not a working mode.

Settings offers 1080p (the lighter Series S profile) and 1440p (the higher-detail
Series X profile). Automatic upscaling requests DLSS Quality when NVIDIA's files
are available; otherwise it uses the game's own upscaling. Download from NVIDIA
fetches optional DLSS support through the included engine, or Use existing files
lets you select sl.interposer.dll from an existing NVIDIA Streamline folder.
No NVIDIA binaries are included in this ZIP.

FRAME RATE AND SHADER PREPARATION
Settings has a 30-240 FPS slider, saved between launches. The default is 60 FPS,
including when upgrading older settings. It applies from the next game start,
including startup screens. A cap is a maximum, not a promised gameplay rate.

Play now prepares the full recorded pipeline catalogue before starting the game,
including pipelines not previously used. This is the default for new and existing
settings. In Settings -> Shader preparation -> Before Play, choose Previously used
pipelines for a shorter pass. Full preparation can take a long time on the first
pass or after an update; compatible completed work is reused on later launches.

For more shader coverage, choose Settings -> Scan game files and prepare shaders.
It first scans your selected local game folder for supported shader containers,
then prepares the full recorded pipeline catalogue. The scan can run before first
play and find translations that have not been recorded by gameplay. It does not
invent unknown pipeline combinations or dynamically generated shaders. The scan
and pipeline steps run as separate processes to release memory between steps.
The scanner recognizes DXBC and supported SGD5 records. It skips known
media and texture extensions. Large archives are read in bounded windows.
Individual shader records above 128 MiB are counted separately. For unchanged files of
at least 64 KiB, repeat scans can read just the indexed shader ranges. Use Rescan
unchanged files too to rebuild the index. Failed translations and unreadable or
oversized files are counted in its log.

Prepare all discovered shaders still offers a catalogue-only pass. Both actions
use the same executable, resolution profile, adapter, cache and shader options as
gameplay. Compiler workers can be 1, 2, 4, 6, 8, 12 or 16. The default is two. Larger
worker counts use more CPU and memory. The actions use the settings shown
without saving unrelated changes.

Cancel preparation stops the process tree and keeps completed compatible work.
Cancelling automatic preparation also leaves the game stopped. Old pipeline
crashes are retried when the relevant engine/driver/settings fingerprint changes;
current crashes remain quarantined. Worker-start failures and incomplete worker
output now stop preparation with an error instead of implying success. Progress
distinguishes processed work from ready pipelines, refusals and compiler crashes.
Use Start game now during automatic preparation to stop the remaining compiler
work and launch through the normal game entry point.

FASTER FULL PREPARATION
Full recorded-pipeline preparation remains the default. Compatible translated
shaders are shared between the two resolution profiles; their pipeline records
and sampler bookkeeping remain separate. Shader bytes, translator settings and
host facts must still match before an entry is reused.

Workers coordinate each missing translation across processes, so they can reuse
one completed result instead of translating the same shader at the same time.
Terminated workers release their ownership, and waits have a timeout. Existing
compatible profile-cache entries are retained, validated and reused. Do not clear
your cache to install this update.

Completed compiler batches now wake their watchdog immediately, removing the
old polling delay while preserving the compiler-hang timeout. This keeps the
same full preparation coverage. The first full pass must still compile missing
work; a specific game or PC speedup has not been measured by the build workflow.

New scenes, rejected shaders, resource loading and GPU work can still cause stalls.
Preloading targets compilation pauses; it does not add missing rendering features
or establish a higher gameplay FPS. Open logs provides separate scan/pipeline logs,
per-session frame timings and rendering-health CSVs. Rendering-health counts are
observations of fallback paths, not an image-quality score.

EMULATOR SETUP
The home screen's Emulator setup button offers official dependency downloads.
Select the Microsoft Visual C++ x64 runtime if needed. Download DLSS is optional;
NVIDIA driver downloads opens the official driver page for your graphics card.
Windows 11 includes .NET Framework and DirectX. Rust is not needed to play this ZIP.

To compile source, expand Build from source and select Rustup and Microsoft C++
Build Tools. Press Download selected, then Open downloads. The official installers
and COASTLINE-SETUP.txt are under %LOCALAPPDATA%\Coastline\downloads\dependencies.
The instructions explain Desktop development with C++, Windows SDK and the exact
Rust 1.98.1 toolchain. The installers download more components when you run them;
they are not full offline installations. Coastline does not run them automatically.

Microsoft installers are checked for a valid Microsoft signature. Rustup is checked
against Rust's published SHA-256. Cancel removes unfinished installer downloads.
No game files or game executables are offered or downloaded.

The launcher closes after starting the emulator to release its own memory. Open
Coastline again for another session. It prevents a second start while this copy
of the emulator is running. Its initial handoff check is not a guarantee
that a game will finish loading: if startup fails later, see Settings > Open logs.

Saves, preferences, cache and logs live under %LOCALAPPDATA%\Coastline, outside
the program folder. Saves are shared between the two resolution profiles; their
pipeline caches are separate; compatible shader translations can be shared.
The package contains no saves or shader caches.
The Coastline F1 menu supports the same resolution, automatic DLSS request, FPS
cap and low-memory choices as the launcher, plus mouse/keyboard input. They apply
at the next start; FPS and statistics overlays are live controls. Automatic DLSS
still needs the optional NVIDIA files. Unrelated upstream switches are not
imported into Coastline's tested preset.

Save and restart waits for this emulator process to close, then returns through
Coastline and its normal shader-preparation path. The dedicated preparation and
restart action requests the full recorded catalogue. Older session settings
cannot silently replace newer saved launcher preferences.

MOUSE AND KEYBOARD
Press F1 in the game, enable MOUSE AND KEYBOARD, then use Save and restart through
Coastline. F1 frees the cursor while the menu is open. KEY BINDINGS at the bottom
of F1 edits keys, mouse buttons and sensitivity. Custom bindings are stored at
%LOCALAPPDATA%\Coastline\bindings.ini and are preserved by updates. The input
toggle is now a shared launcher/F1 preference and stays selected when changing
resolution. The first migration reads the active profile's old input choice;
existing bindings are retained. New installations keep it off until enabled.

Requirements for this build: Windows 11 x64, .NET Framework 4.8, a suitable
Direct3D 12 GPU/driver, and your own supported game files. The package has been
validated only as recorded in validation/; the required graphics fixtures use
D3D12 WARP, Microsoft's software device. They do not establish compatibility or
performance on every graphics card. Making gameplay practical on 16 GB of system
RAM remains ongoing work. No new FPS or visual-parity claim is made here.

KNOWN DEPTH LIMITATION
The tested Windows WARP device ignored depth bounds with ordinary depth testing
disabled. The attempted ALWAYS/no-write workaround also lost required pixel-shader memory
writes, so that production change was withdrawn. This build retains native
depth state and delivers the texture-update, partial-store and proven-loop
corrections. Validation records depth conformance separately, including the
known WARP limitation and the strict test excluded from the broad software-GPU
suite. That strict test remains available in source. See BUILD-INFO.txt and
validation/validation.json for the actual result of this package's run.

The imported engine combined NVIDIA v2026.11.28.03 with the accepted V6/Neptune
work and the DLSS correction, at cbed6f15b9c84e751f3656445b6cb6accb8ab9dd.
This experimental branch modifies that source. See the corresponding source's
ENGINE-SOURCE.txt and engine/docs/rendering-correctness.md for the new changes.
CHANGELOG.txt records the earlier preview history.

SOURCE AND BUILD
Complete corresponding source: source\coastline-source.zip. Extract it, install
the build dependencies above, then run build-all.ps1 in PowerShell 7 to compile
both launcher and engine. To build only the launcher, run build.ps1. It uses the
Windows .NET Framework C# compiler and WPF libraries, with no downloaded launcher
packages. The original generated sunset art is embedded into Coastline.exe.
Build output is under build\. Engine-specific instructions are in engine/README.md.
The packaged engine is engine\CoastlineEngine.exe. See CREDITS.txt for attribution.

Experimental packages are produced by the repository's rendering-validation
workflow. The package contains no game executable or game assets.

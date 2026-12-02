# Coastline Emulator

## Rendering correctness branch

This branch adds texture staging-coherence repairs, packed image-store support,
proven constant-trip shader-loop bounds, rendering-health telemetry and required
Windows upload/readback fixtures.
See [the implementation and validation record](engine/docs/rendering-correctness.md).
Use `scripts/validate-rendering.ps1` and `scripts/package-rendering.ps1` to build
an experimental package with its corresponding source and exact validation
manifest. Gameplay performance, visual parity and full ray tracing still require
separate validation. The 0.1.4 notes below describe the imported release base.

**Known depth limitation:** The tested Windows WARP device ignored depth bounds
when ordinary depth testing was disabled. An attempted ALWAYS/no-write workaround
was withdrawn because it suppressed required late pixel-shader UAV writes. Production depth state remains
native. The build records this conformance limitation explicitly; it does not
claim a depth-bounds fix. The strict conformance test remains available separately.

An experimental Windows Xbox Series emulator project with the native **Sunset** launcher. Coastline combines the previously tested local VIctory-NVIDIA / Neptune integration with a simple Windows interface.

**0.1.4 preview** integrates VIctory-NVIDIA `v2026.11.28.03` controls and the local DLSS camera-constant correction. See [CHANGELOG.txt](CHANGELOG.txt) for the release scope and limitations. Changes that failed local performance comparisons remain experimental.

This repository contains **source code and original launcher artwork only**. Game files, executable downloads, saves, shader caches, captures and NVIDIA SDK binaries are not uploaded here. Supply your own supported local game files at runtime.

## What's included

- A native `Coastline.exe` launcher built from the C# and XAML in this repository.
- The complete emulator source under [`engine/`](engine/), imported from engine revision `cbed6f15b9c84e751f3656445b6cb6accb8ab9dd` and modified by the rendering-correctness changes listed above.
- Play story, remembered local game location, 1080p and 1440p profiles, automatic DLSS Quality when available, and memory-saving defaults.
- A saved **30-240 FPS limit** in Settings, defaulting to **60 FPS**, including for older settings files. It applies at the next game start, including startup screens.
- **Emulator setup** on the home screen downloads official supporting software, with separate choices for playing and building from source.
- **Multiplayer — Coming soon**, displayed as a disabled placeholder. Multiplayer is not implemented.
- Separate Coastline saves and settings, shared saves and compatible translated shaders between resolution profiles, and separate pipeline catalogues and sampler bookkeeping for each profile.
- Mouse/keyboard controls: enable **F1 → MOUSE AND KEYBOARD**, then use **Save and restart** through Coastline. F1 frees the cursor, and **KEY BINDINGS** edits keys and sensitivity. Bindings live in `%LOCALAPPDATA%\Coastline\bindings.ini` and survive updates. The input toggle is now shared by the launcher and F1 and stays selected when changing resolution; its first migration reads the active profile's old input choice.

The launcher closes after handing off to the emulator and prevents another start of the same packaged engine while it is running.

**Play prepares all discovered shader pipelines automatically** before starting the game, including recorded pipelines that have not been used yet. This is also the default when upgrading an older settings file. Settings → Shader preparation → Before Play offers **Previously used pipelines** for a shorter preparation pass. The first full-catalogue pass can take substantially longer; compatible completed work is reused on later launches. Progress and cancellation are available throughout. Once all worker batches are assigned, ordinary Play can defer a batch's final pipeline after 30 seconds without progress. Completed work is kept. Deferred pipelines can compile during gameplay or on a later preparation pass. The manual preparation actions and explicit prepare-and-restart action use the regular compiler watchdog.

For additional coverage, **Scan game files and prepare shaders** in Settings first scans the selected local game folder for supported shader containers, then prepares the full recorded pipeline catalogue. This action works before first play: the file scan can find translations that have never entered the runtime catalogue. It cannot reconstruct unknown pipeline combinations or dynamically generated shaders. The existing scanner supports DXBC and supported SGD5 records, skips known media/texture extensions and files larger than 2 GiB, and reports failed translations and unreadable/oversized files. The scan and pipeline preparation use separate processes to release scan/compiler memory between steps.

**Prepare all discovered shaders** remains available for a catalogue-only pass. Both actions use the exact gameplay executable, adapter, selected profile and shader options. Choose **1, 2 or 4 compiler workers**; the default remains 2. More workers increase concurrent CPU and memory use, rather than the number of shaders that can ultimately be found. Both actions preserve compatible completed work when cancelled and stop their compiler children. Manual preparation uses the settings currently shown without saving unrelated edits.

Failed pipeline compiles are now scoped to the same compatibility fingerprint as completed work. An old engine/driver failure no longer permanently excludes a pipeline after that fingerprint changes; current crashes remain quarantined. Worker startup failures and incomplete worker output are reported as preparation errors. Progress distinguishes attempted work from successful preparation, refusals and compiler crashes. Detailed scan and pipeline counts are saved in separate preparation logs.

There are no shader downloads or bundled caches. New scenes, unsupported shaders, resource loading and GPU work can still cause stalls. Preloading targets compilation pauses; it does not add missing rendering features or establish a gameplay FPS improvement. Per-session frame timing CSV files are saved alongside the engine logs.

### Faster full preparation

Full recorded-pipeline preparation remains the default. The cache changes reduce repeated work without selecting a smaller set of shaders:

- Compatible translations can be reused between the two resolution profiles. Reuse still requires the same shader bytes, translator identity, effective shader options and host facts. Pipeline catalogues, sampler bookkeeping and native driver preparation remain profile-specific.
- Each missing translation has one compiling owner across worker processes. Other workers recheck the stored result when that owner finishes. The operating system releases ownership if a worker is terminated; a bounded wait reports an error instead of hanging indefinitely.
- Existing compatible entries in a profile's old shader cache are validated and reused, then copied into the shared store when possible. Existing caches do not need to be deleted.
- A completed compiler child wakes its watchdog immediately. The preloader no longer waits for a polling sleep after every batch; the compiler-hang deadline remains in force.

The first full pass still has to compile genuinely missing work. These changes do not claim a fixed speedup on a particular game or PC. Keep **Before Play** set to the full-catalogue option for maximum recorded coverage; the game-file scan can discover additional supported shader containers, but unknown pipeline variants still need their game state to be recorded.

### Settings and restarting from F1

When launched through Coastline, F1 offers the supported launcher settings: 1080p/1440p profile, automatic DLSS request, FPS cap, low-memory mode and mouse/keyboard input. These changes apply at the next game start. The FPS and statistics overlays remain live controls. Automatic DLSS still depends on the optional NVIDIA files being available.

**Save and restart** returns through Coastline after the current emulator process exits. The next start applies the supported choices and runs the same shader-preparation path as Play. The dedicated prepare-and-restart action requests full recorded-pipeline preparation. Settings from an older launcher session cannot silently replace newer saved preferences, and arbitrary upstream environment switches are not imported.

## Emulator setup

Choose **Emulator setup** beside Settings. The Visual C++ x64 runtime is offered for playing; optional NVIDIA DLSS support has its own download button. The screen reports the detected runtime and provides NVIDIA's driver page. This preview targets Windows 11 x64, which includes the launcher’s .NET Framework runtime and DirectX.

Expand **Build from source** for Rustup and Microsoft C++ Build Tools with a Windows SDK. These tools are not needed to play the packaged build. Tick the installers you want and choose **Download selected**. Downloads are saved to `%LOCALAPPDATA%\Coastline\downloads\dependencies` with `COASTLINE-SETUP.txt` explaining the C++ workload and Rust **1.98.1** toolchain.

**Open downloads** opens that folder. Installers are not run automatically. The Microsoft and Rust setup programs download their compiler components during installation; downloading the small setup programs does not complete the installation.

Installer downloads follow a fixed vendor allowlist over HTTPS. Microsoft installers must pass Windows signature verification and identify Microsoft Corporation as signer; Rustup must match Rust's published SHA-256. Cancelled or failed transfers remove partial files and retain any previously completed downloads. No game file or game executable is offered. DLSS continues to use the emulator's existing NVIDIA downloader.

Official sources: [Microsoft Visual C++ runtime](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist), [Rust](https://rust-lang.org/tools/install/), [Microsoft C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/), and [NVIDIA drivers](https://www.nvidia.com/en-us/drivers/).

## Build on Windows

Use Windows 11 x64, .NET Framework 4.8, Rust **1.98.1**, and the Visual Studio C++ build tools with a Windows SDK. The emulator's pinned toolchain and dependency lockfile are included.

From a PowerShell terminal in this repository:

```powershell
.\build-all.ps1
.\build\Coastline.exe
```

`build-all.ps1` compiles the launcher and emulator and places the engine in `build\engine\CoastlineEngine.exe`. Build output is ignored by Git. `build.ps1` compiles only the launcher for UI work.

At first launch, select `game_scarlett_master.exe` from your local game folder. Settings can select existing NVIDIA Streamline files or download optional DLSS support directly through the engine's NVIDIA fetcher. No game is downloaded by Coastline.

Preferences, logs, saves and caches are under `%LOCALAPPDATA%\Coastline`. Previous VIctory/Neptune progress is not imported automatically. The Windows ZIP prepared locally is separate from this source repository.

## Validation and current limits

The launcher regression suite covers real process argument handling, environment isolation, duplicate-start detection, preference migration and persistence, shader coverage and worker choices, the two-stage file scan, cancellation of compiler children, profile selection and invalid-file handling. Dependency checks cover redirect restrictions, signatures, checksums, cancelled/interrupted transfers, stalled response streams and preservation of existing files. The rendering workflow also requires the command-line application's scanner and worker-protocol regressions before packaging. Exact results for a generated package are in its `validation/` directory. Native UI and actual gameplay on the target PC remain separate checks for this experimental change.

```powershell
.\test.ps1 -EvidenceRoot "$env:TEMP\Coastline-tests"
```

The bundled engine source preserves its tests and integration reports under `engine/`. The newer paired-lane GPU experiment has not completed live comparisons and is not included in this snapshot. This launcher does not establish improved gameplay FPS or practical operation with 16 GB of system RAM. The local preview was checked on one Windows 11 PC, not certified across all hardware.

`package.ps1` records this release's packaging procedure. It requires the exact engine Git revision and verified executable hash; `-EngineBinary` supports a shared Cargo target directory. It is not required for an ordinary source build. The downloadable package includes the emulator executable and corresponding source; the Git repository retains source only.

## Credits and licence

Coastline launcher code is GPL-3.0-or-later. The emulator retains its original attribution, licence and documented format-table exception; see [`engine/docs/asset-policy.md`](engine/docs/asset-policy.md), [`LICENSE`](LICENSE), and [`CREDITS.txt`](CREDITS.txt).

- VIctory-NVIDIA: <https://github.com/trustno1-coder/VIctory-NVIDIA>
- Neptune source reviewed: <https://github.com/zm0kiemedia/Neptune_VI>
- Mouse/keyboard controls: <https://github.com/ItsMK1/VIctory-MnK-patches>, integrated through VIctory-NVIDIA.
- Original generated sunset artwork and its prompt provenance: [`art/`](art/).

Coastline is an emulator project, not an official game release. It is not affiliated with Rockstar Games, Take-Two, Microsoft or NVIDIA.

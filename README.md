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
- Separate Coastline saves and settings, shared saves between resolution profiles, and separate shader caches.
- Upstream mouse/keyboard controls: enable **F1 → MOUSE AND KEYBOARD**, then close and restart through Coastline. F1 frees the cursor, and **KEY BINDINGS** edits keys and sensitivity. Bindings live in `%LOCALAPPDATA%\Coastline\bindings.ini` and survive updates; the toggle is per resolution profile.

The launcher closes after handing off to the emulator and prevents another start of the same packaged engine while it is running.

**Play prepares previously used shaders automatically** before starting the game. The home screen shows progress and a Cancel preparation button; completed compatible work is reused on later launches. Preparation uses the game's exact engine path, adapter, profile and shader options, with two compiler workers. It can take several minutes after an update or relocation.

For broader preparation, **Prepare all discovered shaders** in Settings compiles the full locally recorded pipeline catalogue, including pipelines not drawn with yet. This can take much longer. Both modes preserve completed work when cancelled and stop their compiler children. There are no shader downloads or bundled caches. A new profile needs a session to discover pipelines; unseen scenes, refused shaders, resource loading and GPU work can still cause stalls. Manual preparation does not save other settings edits. Per-session frame timing CSV files are saved alongside the engine logs.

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

`build-all.ps1` compiles the launcher and emulator and places the engine in `build\engine\victory.exe`. Build output is ignored by Git. `build.ps1` compiles only the launcher for UI work.

At first launch, select `game_scarlett_master.exe` from your local game folder. Settings can select existing NVIDIA Streamline files or download optional DLSS support directly through the engine's NVIDIA fetcher. No game is downloaded by Coastline.

Preferences, logs, saves and caches are under `%LOCALAPPDATA%\Coastline`. Previous VIctory/Neptune progress is not imported automatically. The Windows ZIP prepared locally is separate from this source repository.

## Validation and current limits

The launcher passed **90 assertions**, including real process argument handling, environment isolation, duplicate-start detection, preferences, FPS cap migration and persistence, both shader-preparation modes and child-process cancellation, profile selection and invalid-file handling. Dependency downloads passed **29 additional checks** covering redirect restrictions, signatures, checksums, cancelled/interrupted transfers, stalled response streams and preservation of existing files. Native UI checks verified automatic preparation, cancellation without starting the game, launch after preparation, and the full-catalogue option. All three official installers were also downloaded and verified without running them.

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

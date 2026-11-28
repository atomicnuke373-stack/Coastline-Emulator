# Coastline Emulator

An experimental Windows Xbox Series emulator project with the native **Sunset** launcher. Coastline combines the previously tested local VIctory-NVIDIA / Neptune integration with a simple Windows interface.

This repository contains **source code and original launcher artwork only**. Game files, executable downloads, saves, shader caches, captures and NVIDIA SDK binaries are not uploaded here. Supply your own supported local game files at runtime.

## What's included

- A native `Coastline.exe` launcher built from the C# and XAML in this repository.
- The complete emulator source under [`engine/`](engine/), matching the local preview's engine revision `b33896bcb23c8b791143877003b16c3004dd2346`.
- Play story, remembered local game location, 1080p and 1440p profiles, automatic DLSS Quality when available, and memory-saving defaults.
- A saved **30-240 FPS limit** in Settings, defaulting to **60 FPS**, including for older settings files. It applies at the next game start, including startup screens.
- **Emulator setup** on the home screen downloads official supporting software, with separate choices for playing and building from source.
- **Multiplayer — Coming soon**, displayed as a disabled placeholder. Multiplayer is not implemented.
- Separate Coastline saves and settings, shared saves between resolution profiles, and separate shader caches.

The launcher closes after handing off to the emulator and prevents another start of the same packaged engine while it is running.

**Prepare cached shaders** in Settings compiles pipelines recorded by previous sessions for the selected profile, using the same engine path and shader options as Play. This can move compilation caused by relocating the emulator ahead of gameplay. It uses two workers, displays progress, saves a local log, and can be cancelled without leaving its compiler children running. There are no shader downloads. A new profile needs a play session first; previously unseen scenes, resource loading and GPU stalls still need separate work. Preparation does not save other settings edits.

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

The launcher passed **76 assertions**, including real process argument handling, environment isolation, duplicate-start detection, preferences, FPS cap migration and persistence, shader preparation and child-process cancellation, profile selection and invalid-file handling. Dependency downloads passed **29 additional checks** covering redirect restrictions, signatures, checksums, cancelled/interrupted transfers, stalled response streams and preservation of existing files. All three official installers were also downloaded and verified without running them. The original relocated local ZIP started the real engine and reached its opening player-selection screen; the launcher exited after handoff.

```powershell
.\test.ps1 -EvidenceRoot "$env:TEMP\Coastline-tests"
```

The bundled engine source preserves its tests and integration reports under `engine/`. The newer paired-lane GPU experiment has not completed live comparisons and is not included in this snapshot. This launcher does not establish improved gameplay FPS or practical operation with 16 GB of system RAM. The local preview was checked on one Windows 11 PC, not certified across all hardware.

`package.ps1` records the packaging procedure for the original measured local preview. It requires that original engine Git worktree and its exact verified executable hash; it is not required for an ordinary source build.

## Credits and licence

Coastline launcher code is GPL-3.0-or-later. The emulator retains its original attribution, licence and documented format-table exception; see [`engine/docs/asset-policy.md`](engine/docs/asset-policy.md), [`LICENSE`](LICENSE), and [`CREDITS.txt`](CREDITS.txt).

- VIctory-NVIDIA: <https://github.com/trustno1-coder/VIctory-NVIDIA>
- Neptune source reviewed: <https://github.com/zm0kiemedia/Neptune_VI>
- Original generated sunset artwork and its prompt provenance: [`art/`](art/).

Coastline is an emulator project, not an official game release. It is not affiliated with Rockstar Games, Take-Two, Microsoft or NVIDIA.

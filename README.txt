COASTLINE EMULATOR — SUNSET LAUNCHER 0.1.2 PREVIEW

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

Prepare cached shaders uses shaders recorded by earlier sessions in the selected
resolution profile. Use it after moving/updating Coastline to move that compilation
before gameplay. It uses two compiler workers and may take several minutes. Cancel
preparation stops its compiler processes; completed work remains cached. This does
not download shaders or game files. New scenes still need their own shaders, and
the button does not remove resource-loading or GPU stalls. Preparation logs are
available through Open logs. Preparation does not save other settings changes.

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
shader caches are separate. Existing VIctory/Neptune saves are left untouched and
are not automatically imported. No saves or shader caches are included here.
Changing the resolution in this launcher is the supported way to choose its next
start; changes saved by the engine's F1 menu are not imported into this launcher.

Requirements for this preview: Windows 11 x64, .NET Framework 4.8, a suitable
Direct3D 12 GPU/driver, and your own supported game files. The package has been
checked on this PC, not certified for every machine. Making gameplay practical
on 16 GB of system RAM remains ongoing work. No new FPS claim is made here.

The engine is the previously measured local VIctory-NVIDIA / Neptune integration
from source commit b33896bcb23c8b791143877003b16c3004dd2346. Later GPU experiments
are not promoted into this preview. Engine provenance and licences are included.

SOURCE AND BUILD
Coastline source: source\launcher-source.zip. Extract it, then run build.ps1 using
Windows PowerShell or PowerShell 7. It uses the Windows .NET Framework C# compiler
and WPF libraries, with no downloaded launcher packages. The original generated
sunset art is embedded into Coastline.exe. Build output is under build\.
Engine source: source\engine-source.zip. Its README and Rust build instructions
are included in that archive. The engine binary remains engine\victory.exe;
Coastline is the launcher name and retains the engine's original attribution.

The source repository and local downloadable package are separate. This ZIP has
not been published. The package contains no game executable or game assets.

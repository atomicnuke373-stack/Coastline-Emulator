COASTLINE EMULATOR — SUNSET LAUNCHER 0.1.4 PREVIEW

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

Play automatically prepares previously used shader pipelines before launching the
game, using the same executable, resolution profile, adapter and cache. Progress
appears on the home screen; Cancel preparation stops the compiler processes and
keeps completed work. The game starts only after preparation succeeds. This may
take several minutes after an update or moving Coastline; completed compatible
work is skipped on subsequent launches.

Settings -> Prepare all discovered shaders covers the entire locally recorded
pipeline catalogue, including pipelines not drawn with yet. It can take much longer
than normal pre-launch preparation. Two compiler workers limit concurrent work;
cancellation is available throughout. This does not download shaders or game files.
The emulator needs a prior session to discover pipelines: it cannot precompile
every unseen scene on the first-ever launch. New scenes, rejected shaders, resource
loading and GPU work can still cause stalls. Preparation logs and per-session frame
timing CSV files are available through Open logs. Manual preparation uses the
settings currently shown without saving other changes.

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
start. F1's MOUSE AND KEYBOARD choice is applied on the next Coastline launch;
other F1 settings are not imported into this launcher.

MOUSE AND KEYBOARD
Press F1 in the game, enable MOUSE AND KEYBOARD, then close and restart through
Coastline. F1 frees the cursor while the menu is open. KEY BINDINGS at the bottom
of F1 edits keys, mouse buttons and sensitivity. Custom bindings are stored at
%LOCALAPPDATA%\Coastline\bindings.ini and are preserved by updates. The input
toggle is saved per resolution profile. It is off until you enable it.

Requirements for this preview: Windows 11 x64, .NET Framework 4.8, a suitable
Direct3D 12 GPU/driver, and your own supported game files. The package has been
checked on this PC, not certified for every machine. Making gameplay practical
on 16 GB of system RAM remains ongoing work. No new FPS claim is made here.

The engine combines NVIDIA v2026.11.28.03 with the accepted V6/Neptune work
and the DLSS correction, at cbed6f15b9c84e751f3656445b6cb6accb8ab9dd.
See CHANGELOG.txt for included work, exclusions and validation limits.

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

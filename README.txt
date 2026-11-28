COASTLINE EMULATOR — SUNSET LAUNCHER 0.1 LOCAL PREVIEW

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

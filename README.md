# Assassin's Creed (PC) – Android port (Lazy JIT & Static Recompilation)

The PC version of **Assassin's Creed: Director's Cut** as a native Android app (arm64), playable
offline. Available in **two editions**:

- **Lazy JIT Edition (`--lazy`) — Direct APK Download**: **Ready to download from
  [GitHub Releases](https://github.com/zwaetschge/assassins-creed-android/releases)** (~4 MB, 100%
  clean-room, zero game bytes, no PC or Docker build needed). Install on your ARM64 Android device,
  import your legally owned GOG copy in the in-app launcher, and play — x86 code from
  `AssassinsCreed_Dx9.exe` and `binkw32.dll` compiles lazily on-device via a clean-room Rust
  `iced-x86` + Cranelift ARM64 JIT (with native 128-bit NEON SIMD) into an ASLR-safe persistent
  disk cache.
- **Expert AOT Edition (build it yourself)**: Full ahead-of-time x86 → C → Clang `-O2`/`-O1`
  static recompilation of all 151,315 functions of `AssassinsCreed_Dx9.exe` + `binkw32.dll` on your
  PC for peak frame pacing. **Never share Expert AOT APKs**, as they contain code derived from your
  EXE.

Both editions share the exact same custom Win32 runtime (`kernel32`/`user32`/Winsock/DirectInput/
XInput/DirectSound), Direct3D 9 → DXVK-Native → Vulkan renderer, and AAudio output. No emulator,
no Wine, no Box64.

> [!IMPORTANT]
> **Legal / Bring Your Own Game (BYOG)**
> This repository and the Lazy JIT Release APK contain **zero copyrighted game files, Ubisoft
> assets, or recompiled game code**. You must supply your own legally purchased PC copy of
> **Assassin's Creed: Director's Cut (GOG 1.02)** (`DataPC*.forge`, `Resources/`, `Videos/`,
> `AssassinsCreed_Dx9.exe`, `binkw32.dll`). *Assassin's Creed* is a trademark of Ubisoft; this
> project is not affiliated with or endorsed by Ubisoft or GOG.

*Deutsche Version: [README.de.md](README.de.md)*

## Quick Start (No PC Needed): Direct Lazy JIT APK

1. Download **`AssassinsCreed-Android-0.5.0-lazy.apk`** (~4 MB) from
   **[GitHub Releases](https://github.com/zwaetschge/assassins-creed-android/releases/latest)** and
   install it on your ARM64 Android device (allow installs from unknown sources, or `adb install -r`).
2. Start **AC Recomp** → **Import game data** → pick your legally owned **GOG Assassin's Creed:
   Director's Cut 1.02** folder **or** a ZIP of it (~6.5 GB).
3. Tap **Play**. Boot #1 compiles encountered functions on-device into the persistent JIT cache
   (live progress shown on screen); Boot #2+ loads straight from cache in seconds.

| | **Lazy JIT Edition** (`--lazy`) | **Expert AOT Edition** (`<game dir>`) |
| :--- | :--- | :--- |
| **APK Size** | **~4 MB** (100% clean-room, zero game bytes) | ~153 MB (contains statically lifted ARM64 code) |
| **PC Build Required?** | **No** (ready on GitHub Releases, or `./build.sh --lazy` without game files) | Yes (Docker build with ≥ 32 GB RAM & your GOG copy) |
| **How Game Code Runs** | On-device **Cranelift ARM64 JIT** + **persistent disk cache** (`acjit-v1`) | All 151,315 EXE + 876 Bink functions precompiled by Clang |
| **Vulkan / Audio / Controls** | Identical (DXVK-Native D3D9, DirectSound 8 + AAudio, XInput + Touch) | Identical |

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/masyaf.jpg" alt="Altaïr in Masyaf village square on the AYN Odin 3"><br><sub>Masyaf village square on the AYN Odin 3 (German UI)</sub></td>
    <td width="50%"><img src="docs/images/animus-training.jpg" alt="Animus training area with crowd and controller glyphs"><br><sub>Animus training crowd with controller HUD</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/abstergo-lab.jpg" alt="Abstergo laboratory scene"><br><sub>Abstergo laboratory</sub></td>
    <td width="50%"><img src="docs/images/animus-menu.jpg" alt="Animus main menu"><br><sub>Animus main menu</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/intro-bink.jpg" alt="Intro cutscene decoded by statically recompiled binkw32.dll"><br><sub>Intro video via statically recompiled binkw32.dll</sub></td>
    <td width="50%"><img src="docs/images/launcher.jpg" alt="App start screen"><br><sub>Start screen of the app (English, German, French, Italian, Spanish)</sub></td>
  </tr>
</table>

## Status

Playable, experimental. Verified on device (**AYN Odin 3**, Snapdragon 8 Elite / Adreno 830,
Android 15): Bink intro videos, title screen, profile creation with soft keyboard, Animus main
menu, saves, Abstergo lab dialogue with 3D audio, Animus training tutorial, and walking/camera in
the Masyaf village square at 30.0 fps locked, or 60.0 fps in menus/Animus/interiors and
49–51 fps in dense Masyaf crowds on Standard power mode (3.07 GHz; locked 60 fps in High Performance
mode at 4.32 GHz). Details and evidence: [`port/RECOMP_STATUS.md`](port/RECOMP_STATUS.md).

Not yet verified end to end: combat, free-running across later memories, and full-campaign
completion. Devices with Mali GPUs have DXVK workarounds in place but are untested.

## What you need

- Your PC copy of **Assassin's Creed: Director's Cut (GOG 1.02)**, extracted (for example with
  `innoextract setup_assassins_creed_1.02_v2_(german)_(28524).exe`), matching these exact SHA-256
  hashes (`port/ref-hashes.sha256`):
  - `AssassinsCreed_Dx9.exe`: `2fa8d50c60398cc249c6d908de46b15f48e445dd0c605b5956e94fa2f445a713`
  - `binkw32.dll`: `603d0a96d1f27422f88d78b20ca525975ebe5e0d7667e62b98a3db80766702b4`
  - `eax.dll`: `70c38f00d9fb722bcee85e4de6b30edbe580adefb49925c641978deb01a2601b`
- To build: a machine with **Docker** (Linux, macOS, or Windows with WSL2; on Apple-silicon Macs
  Docker emulates x86-64, which is slower), **≥ 32 GB RAM**, **~40 GB free disk** and internet
  access (the build downloads the Android SDK/NDK and third-party sources).
- To play: an Android device with 64-bit ARM, **Vulkan 1.1+**, Android 10+, and **~7.5 GB free
  storage** for the APK and imported game data.

## Build

```sh
git clone https://github.com/zwaetschge/assassins-creed-android.git
cd assassins-creed-android

# Clean-room Lazy JIT APK (~4 MB, zero game files needed at build time):
./build.sh --lazy

# OR Expert AOT APK (~153 MB, full static Clang recompile from your GOG copy):
./build.sh "/path/to/Assassins Creed"        # extracted GOG game folder
#  or: ./build.sh "/path/to/AssassinsCreed.zip"
```

Result: `out/AssassinsCreed-Android-<version>-lazy.apk` (~4 MB) or `out/AssassinsCreed-Android-<version>.apk` (~153 MB).


NOTE:
Patches only work in expert build.
Run expert build one time (So that it will download dxvk source files, ignore failures or errors as long as the source files are downloaded).
Then do
```sh
cp patched/dxvk_swapchain_blitter.h third_party/dxvk-native/src/dxvk/dxvk_swapchain_blitter.h 
cp patched/dxvk_swapchain_blitter.cpp third_party/dxvk-native/src/dxvk/dxvk_swapchain_blitter.cpp
cp patched/sgsr_mobile_spv.h third_party/dxvk-native/src/dxvk/sgsr_mobile_spv.h 
```
Compile an expert build again.

What `build.sh` does (in Docker; details in `tools/build_all.sh`):

1. copies `AssassinsCreed_Dx9.exe`, `binkw32.dll` and `eax.dll` from your game folder/ZIP to `ref/`
   and checks their SHA-256 hashes
2. fetches the pinned third-party sources (`tools/fetch_deps.sh`): DXVK native 1.9.2b and the
   lifter `pcrecomp` with this port's patches (`tools/patches/pcrecomp`)
3. unpacks the address-only function maps (`port/catalog/*.json.xz`, 151,315 main + 2 extra
   functions)
4. **lifts** x86 → C: 8 shards of `AssassinsCreed_Dx9.exe`, the extra functions, and `binkw32.dll`
   (876 functions) into `gen/` (stays on your machine)
5. prepares DXVK D3D9 for Android and compiles its built-in SPIR-V shaders
6. compiles `libacrecomp.so` for `arm64-v8a` with the Android NDK (127 hot files at `-O2` with
   profile-guided symbol ordering, 3 huge cold files at `-O0` one at a time, the rest at `-O1`)
7. packages and signs the APK with Gradle (the key stays in `work/` and is reused by later builds,
   so updates install over the previous version)

Less RAM? `JOBS=2 LIFT_JOBS=2 ./build.sh …` limits parallel compilers and lift shards. Docker
Desktop (macOS/Windows) defaults to a small VM memory limit — raise it to ≥ 32 GB if you have it
(or use `JOBS=1` on 16 GB machines, which takes longer).
Linux without Docker: install the tools listed in `build/Dockerfile`, then run
`tools/build_all.sh "/path/to/Assassins Creed"`.

## Install and play

1. Copy `out/AssassinsCreed-Android-<version>.apk` to the device and install it (allow installs
   from unknown sources, or `adb install -r`).
2. Start **AC Recomp** → **Import game data** → pick your extracted Assassin's Creed folder **or**
   a ZIP of it. The app verifies `AssassinsCreed_Dx9.exe` and copies only the files the game needs
   (`AssassinsCreed_Dx9.exe`, DLLs, `.map`, `DataPC*.forge`, `Resources/`, `Videos/`, ~6.5 GB).
3. Tap **Play**.

Saves and profiles live in `Android/data/ch.plum.acrecomp/files/user/`. Rebuilding with the same
`work/` folder keeps the signing key so newer APKs update in place without losing game data or
saves.

## What works

- **Languages:** the start screen and in-game texts/subtitles support **English, German, French,
  Italian and Spanish** (follows the device language by default; changeable under **Settings →
  Language**). Spoken dialogue uses the voice archives present in your installation (GOG DE:
  German; missing language voice packs fall back automatically).
- **Controls:** built-in handheld controller or USB/Bluetooth gamepad in Xbox layout (sticks,
  triggers, D-pad, face buttons, rumble). Without a controller, an **on-screen touch gamepad**
  appears automatically: floating left stick (move), right-side drag (camera), A/B/X/Y, **LOCK**
  (LT, hold), **HIGH** (RT toggle for High Profile), LB/RB, D-pad, ☰/◫. Configurable under
  *Settings → Touch controls* (automatic / always / off).
- **Text input** (profile names): tap the ⌨ button in the top-right corner to open the Android soft
  keyboard.
- **Videos and audio:** Bink intro/logo videos decoded natively by statically recompiled
  `binkw32.dll`; DARE sound engine and Bink audio mixed through a DirectSound 8 software mixer with
  3D positioning over AAudio (with automatic recovery if Android switches audio routes).
- **Frame rate:** 30 fps (default, matching the original target) or 60 fps (60 fps in interiors/menus;
  42–45 fps in dense crowds on Odin 3 Standard mode, ~60 fps in High Performance mode), always presented with VSync.

## What doesn't work / known limitations

- Only the **DX9** executable of GOG Director's Cut 1.02 is supported (the function catalog and
  C++ exception table are pinned to this build; the DX10 executable is not used).
- Long campaign progression, combat and later cities are not yet systematically verified on device.
- Devices with Mali or PowerVR GPUs are untested.

## For developers

- `runtime/` portable Win32 runtime (`tm_` base + `ac_*.c` for Assassin's Creed: ANSI Win32,
  INI/registry, XInput 1.3, D3DX9 constant tables, DirectSound 8 + DS3D software mixer, Bink glue)
- `gfx/d3d9/` guest Direct3D 9 COM bridge (vtable thunks, dynamic buffer shadowing, full-screen
  quad-to-triangle Adreno fix), `gfx/dxvk9/` DXVK native 1.9.2b D3D9-only build + Android WSI
- `android/` Android app (localized start screen, SAF folder/ZIP importer, touch pad, JNI bridge)
- `host/` Linux x86-64 debug host running the same runtime on Xvfb + Mesa lavapipe
- `config/` lifter settings (`eh_wrap.txt`, `extra_funcs.txt`, `hot_files.txt`, `cold_files.txt`)
- `tools/` lift driver, DLL lifter, catalog packer, Unicorn oracle (`tools/diag/replay.py`), build
  and device helpers (configure local paths/serial in `work/local.env`; see `tools/env.sh`)
- Before pushing changes, run `python3 tools/audit_clean_tree.py`: it fails on game files,
  binaries, private paths, LAN IPs or keys.
- Full technical notes and evidence ledger: [`port/RECOMP_STATUS.md`](port/RECOMP_STATUS.md).

## Legal & License

This repository contains no files and no code from Assassin's Creed, only original code,
address-only catalogs, patches and build tools. You build with your own, lawfully acquired copy;
the APK you get is for you only. *Assassin's Creed* is a trademark of Ubisoft; this project is not
affiliated with Ubisoft or GOG.

The code in this repository is licensed under the **MIT License** ([`LICENSE`](LICENSE)).
Third-party components and licenses: [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

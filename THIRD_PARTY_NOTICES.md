# Third-Party Notices & Legal Disclaimer

## Game files and binaries (not included)

This repository contains **no** copyrighted files from *Assassin's Creed* (Ubisoft): no game
executables, DLLs, `.forge` archives, textures, sounds, Bink videos, shaders, saves, language
files, and no C code translated from the game.

To build and run the Android application you must supply your own legally owned copy of
**Assassin's Creed: Director's Cut** (PC, GOG build 1.02). Everything the build produces from it
stays on your machine (`ref/`, `gen/`, `work/`, `out/`) and on your device. **Do not upload or
redistribute built APKs, `libacrecomp.so`, lifted C sources, or game data** — they are derived
from your copy of the game.

---

## Included in this repository

| Component | Where | License |
|---|---|---|
| D3D9 guest COM bridge and DXVK Android WSI/shader build scripts, adapted from [nfsu2-recompiled](https://github.com/sp00nznet/nfsu2-recompiled) | `gfx/d3d9/`, `gfx/dxvk9/` | MIT |
| Vulkan headers (`vulkan_android.h`, `vulkan_xlib.h`) | `gfx/dxvk9/include/` | Apache-2.0 (© The Khronos Group Inc.) |
| Lifter driver (`tools/run_lift.py`), adapted from nfsu2-recompiled | `tools/run_lift.py` | MIT |
| Gradle wrapper | `android/gradlew`, `android/gradle/wrapper/` | Apache-2.0 (© Gradle Inc.) |

## Fetched at build time (`tools/fetch_deps.sh`)

| Component | Version | License |
|---|---|---|
| [pcrecomp](https://github.com/sp00nznet/pcrecomp) (lifter + `runtime/recomp32` headers) | `35548b8` + `tools/patches/pcrecomp/*.patch` | MIT |
| [dxvk-native](https://github.com/Joshua-Ashton/dxvk-native) (Direct3D 9 → Vulkan) | `native-1.9.2b` (`c8dc91fa`) | zlib/libpng (`gfx/dxvk9/DXVK-LICENSE`) |
| [libadrenotools](https://github.com/bylaws/libadrenotools) (custom Vulkan driver loader) | HEAD | BSD-2-Clause |
| [Mesa Turnip](https://github.com/K11MCH1/AdrenoToolsDrivers) (Freedreno Vulkan driver for Adreno 6xx/7xx) | `v26.0.0-R8 GMEM` | MIT |

## Build-time tooling (Docker image, `build/Dockerfile`)

- **Android SDK / NDK r27 (`27.3.13750724`) / CMake 3.31.6** — Apache-2.0 / Android SDK License
- **OpenJDK 17** — GPL-2.0-with-classpath-exception
- **glslang / SPIRV-Tools** — BSD-3-Clause / Apache-2.0
- **Capstone 5.0.9** — BSD-3-Clause
- **pefile 2024.8.26** — MIT

The full license texts ship with each fetched source tree in `third_party/`.

## Trademarks

*Assassin's Creed* is a trademark of Ubisoft Entertainment. This project is an independent,
unofficial recompilation and compatibility kit and is not affiliated with, endorsed, or sponsored
by Ubisoft or GOG.

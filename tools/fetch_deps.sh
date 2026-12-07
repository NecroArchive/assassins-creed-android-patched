
#!/bin/sh
# Third-party sources at the exact revisions this port was built and tested with.
# usage: tools/fetch_deps.sh            (skips what is already there)
set -e
cd "$(dirname "$0")/.."
mkdir -p third_party

clone_tag() {   # dir url tag
  [ -d "third_party/$1/.git" ] && return 0
  echo "fetch $1 $3"
  git -c advice.detachedHead=false clone -q --depth 1 --branch "$3" "$2" "third_party/$1"
}

clone_tag dxvk-native https://github.com/Joshua-Ashton/dxvk-native.git native-1.9.2b   # c8dc91fa, zlib

# Overlay patched DXVK swapchain blitter files after dxvk-native is fetched
if [ -d "patched" ]; then
  echo "apply patched DXVK swapchain blitter from patched/"
  mkdir -p third_party/dxvk-native/src/dxvk gfx/dxvk9
  for f in dxvk_swapchain_blitter.h dxvk_swapchain_blitter.cpp sgsr_mobile_spv.h; do
    if [ -f "patched/$f" ]; then
      cp -f "patched/$f" "third_party/dxvk-native/src/dxvk/$f"
      cp -f "patched/$f" "gfx/dxvk9/$f"
    fi
  done
fi

# Custom Vulkan driver loader (BSD-2-Clause) + open-source Mesa Turnip (MIT) for Adreno 6xx/7xx.
if [ ! -d third_party/libadrenotools/.git ]; then
  echo "fetch libadrenotools"
  git clone -q --depth 1 --recursive https://github.com/bylaws/libadrenotools.git third_party/libadrenotools
fi

if [ ! -f third_party/turnip/libvulkan_turnip.so ]; then
  echo "fetch Mesa Turnip v26.0.0-R8 GMEM (MIT open-source Adreno 6xx/7xx + a710/a720 Vulkan driver)"
  mkdir -p third_party/turnip
  TMPZIP=$(mktemp /tmp/turnip.XXXXXX.zip)
  if curl -fsSL -o "$TMPZIP" "https://github.com/K11MCH1/AdrenoToolsDrivers/releases/download/v26.0.0-rc08/Turnip_v26.0.0_R8_Gmem.zip"; then
    python3 -c 'import zipfile, sys; z=zipfile.ZipFile(sys.argv[1]); n=[x for x in z.namelist() if x.endswith(".so")][0]; open(sys.argv[2],"wb").write(z.read(n[0]))' "$TMPZIP" third_party/turnip/libvulkan_turnip.so
  else
    echo "warning: could not fetch Turnip ZIP; building without bundled Turnip"
  fi
  rm -f "$TMPZIP"
fi

# The lifter: upstream pcrecomp (MIT) at 35548b8 plus this port's changes (tools/patches/pcrecomp).
if [ ! -d third_party/pcrecomp/.git ]; then
  echo "fetch pcrecomp 35548b8 + $(ls tools/patches/pcrecomp/*.patch | wc -l) patches"
  git clone -q https://github.com/sp00nznet/pcrecomp.git third_party/pcrecomp
  git -C third_party/pcrecomp -c advice.detachedHead=false checkout -q 35548b8d0fd8aa853da67edcf7cd6134f6b9cdc7
  git -C third_party/pcrecomp -c user.name=build -c user.email=build@localhost am -q "$PWD"/tools/patches/pcrecomp/*.patch
  test "$(git -C third_party/pcrecomp rev-parse HEAD^{tree})" = "$(cat tools/patches/pcrecomp/TREE)" \
    || { echo "pcrecomp: patched tree differs from the tested one"; exit 1; }
fi

echo "third-party sources ready"

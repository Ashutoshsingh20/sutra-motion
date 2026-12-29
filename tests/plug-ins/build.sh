#!/usr/bin/env bash
# Build the plug-ins that the VST3 and OpenFX tests use. They are not part of the app and are not
# kept in the repository: the sources come from the official projects.
#
#   git clone --depth 1 https://github.com/steinbergmedia/vst3_pluginterfaces.git $SRC/pluginterfaces
#   git clone --depth 1 https://github.com/steinbergmedia/vst3_base.git           $SRC/base
#   git clone --depth 1 https://github.com/steinbergmedia/vst3_public_sdk.git     $SRC/public.sdk     (all MIT)
#   git clone --depth 1 https://github.com/AcademySoftwareFoundation/openfx.git   $SRC/openfx         (BSD-3)
#
# Usage: tests/plug-ins/build.sh vst3|openfx $SRC <output folder>
# Then:  SUTRA_VST3_PATH=<output folder> cargo test --release -p filmcraft-platform vst3
#        OFX_PLUGIN_PATH=<output folder> cargo test --release -p filmcraft-platform openfx
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WHAT="$1" SRC="$(cd "$2" && pwd)"
mkdir -p "$3"
OUT="$(cd "$3" && pwd)"
OBJ="$(mktemp -d)"
trap 'rm -rf "$OBJ"' EXIT
export MACOSX_DEPLOYMENT_TARGET=14.0
CXX=(clang++ -std=c++17 -O2 -w -fvisibility=hidden -arch arm64)

# plist <bundle> <executable> <package type>
plist() {
  cat >"$1/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$2</string>
<key>CFBundleIdentifier</key><string>test.sutramotion.$2</string>
<key>CFBundleName</key><string>$2</string>
<key>CFBundlePackageType</key><string>$3</string>
<key>CFBundleVersion</key><string>1.0</string>
</dict></plist>
P
}

vst3() {
  local flags=(-I"$SRC" -I"$OBJ" -DRELEASE=1 -DNDEBUG=1) f o
  # the file CMake would write for the samples
  printf '#pragma once\n#define MAJOR_VERSION_STR "1"\n#define MAJOR_VERSION_INT 1\n#define SUB_VERSION_STR "2"\n#define SUB_VERSION_INT 2\n#define RELEASE_NUMBER_STR "3"\n#define RELEASE_NUMBER_INT 3\n#define BUILD_NUMBER_STR "4"\n#define BUILD_NUMBER_INT 4\n#define FULL_VERSION_STR "1.2.3.4"\n' >"$OBJ/projectversion.h"
  local common=()
  for f in "$SRC"/pluginterfaces/base/{conststringtable,coreiids,funknown,ustring}.cpp \
    "$SRC"/base/source/{baseiids,fbuffer,fdebug,fobject,fstreamer,fstring,updatehandler}.cpp "$SRC"/base/thread/source/{flock,fcondition}.cpp \
    "$SRC"/public.sdk/source/main/{macmain,pluginfactory,moduleinit}.cpp "$SRC"/public.sdk/source/common/{commoniids,pluginview}.cpp \
    "$SRC"/public.sdk/source/vst/{vstaudioeffect,vstbus,vstcomponent,vstcomponentbase,vsteditcontroller,vstinitiids,vstparameters,vstpresetfile}.cpp \
    "$SRC"/public.sdk/source/vst/utility/{stringconvert,testing,vst2persistence}.cpp "$SRC"/public.sdk/source/common/{commonstringconvert,memorystream}.cpp; do
    o="$OBJ/$(basename "$f" .cpp).o"
    "${CXX[@]}" "${flags[@]}" -c "$f" -o "$o" &
    common+=("$o")
  done
  wait
  # an archive: the single-component class of the SDK brings its own copy of the controller
  ar -rcs "$OBJ/libsdk.a" "${common[@]}"
  # one <name> <sources…>
  one() {
    local name="$1" b="$OUT/$1.vst3"
    shift
    rm -rf "$b"
    mkdir -p "$b/Contents/MacOS"
    "${CXX[@]}" "${flags[@]}" -bundle -o "$b/Contents/MacOS/$name" "$@" "$OBJ/libsdk.a" -framework CoreFoundation \
      -exported_symbols_list "$SRC/public.sdk/source/main/macexport.exp"
    plist "$b" "$name" BNDL
    printf 'BNDL????' >"$b/Contents/PkgInfo"
    codesign --force --sign - "$b" 2>/dev/null
    echo "built $b"
  }
  local s="$SRC/public.sdk/samples/vst"
  one "Test Bench" "$HERE/vst3/bench.cpp" "$SRC/public.sdk/source/vst/vstsinglecomponenteffect.cpp"
  one ADelay "$s"/adelay/source/*.cpp
  one "Program Change" "$s"/programchange/source/*.cpp
  one mda "$s"/mda-vst3/source/*.cpp
}

openfx() {
  local s="$SRC/openfx" f o common=()
  local flags=(-I"$SRC/openfx/include" -I"$SRC/openfx/Support/include" -I"$SRC/openfx/Support/Plugins/include" -DNDEBUG)
  for f in "$s"/Support/Library/*.cpp; do
    o="$OBJ/$(basename "$f" .cpp).o"
    "${CXX[@]}" "${flags[@]}" -c "$f" -o "$o" &
    common+=("$o")
  done
  wait
  ar -rcs "$OBJ/libsupport.a" "${common[@]}"
  # one <name> <sources…>
  one() {
    local name="$1.ofx" b="$OUT/$1.ofx.bundle"
    shift
    rm -rf "$b"
    mkdir -p "$b/Contents/MacOS"
    "${CXX[@]}" "${flags[@]}" -bundle -o "$b/Contents/MacOS/$name" "$@" "$OBJ/libsupport.a" -framework OpenGL -framework Foundation
    plist "$b" "$name" BNDL
    codesign --force --sign - "$b" 2>/dev/null
    echo "built $b"
  }
  one Bench "$HERE/openfx/bench.cpp"
  one Invert "$s/Support/Plugins/Invert/invert.cpp"
  one Basic "$s/Support/Plugins/Basic/basic.cpp"
  one Noise "$s/Support/Plugins/Generator/noise.cpp"
  # a transition, which the list has to say
  one CrossFade "$s/Support/Plugins/Transition/crossFade.cpp"
}

"$WHAT"

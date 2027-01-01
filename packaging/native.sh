#!/bin/bash
# Builds the C libraries of the app for Windows and Linux: native.sh <folder>
#
# They are made from the official source archives, each checked by its SHA-256. The
# folder then has include/, lib/, on Windows also bin/, and licenses/. libheif can
# only read, as in bundle.sh, and nothing in here is under the GPL alone. On Windows,
# they have Microsoft's runtime inside: the GPL does not allow its DLLs in a package.
#
# On Linux it needs clang, its OpenMP library, cmake, ninja, nasm and python3. On
# Windows it runs in Git's bash, started where Microsoft's compiler is set up,
# and needs LLVM in its usual place, cmake, ninja and python.
set -euo pipefail

out=${1:?usage: native.sh <folder>}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out/downloads"
out=$(cd "$out" && pwd)
work=$out/work
rm -rf "$work"
mkdir -p "$work" "$out/licenses"

fail() {
    echo "native.sh: $*" >&2
    exit 1
}

has_sum() {
    [ "$(sha256sum "$1" | cut -d ' ' -f 1)" = "$2" ]
}

# fetch <SHA-256> <address>: puts the file into downloads/ under its own name.
fetch() {
    local sum=$1 url=$2 file=$out/downloads/${2##*/}
    [ ! -f "$file" ] || ! has_sum "$file" "$sum" || return 0
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$file" "$url" ||
        fail "cannot fetch $url"
    has_sum "$file" "$sum" || fail "$url is not the file that was expected"
}

# unpack <name> <version> <terms> <SHA-256> <address> <license file>...
# Puts the source into work/<name>, and its texts into licenses/<name>.
unpack() {
    local name=$1 version=$2 terms=$3 sum=$4 url=$5 text
    shift 5
    fetch "$sum" "$url"
    mkdir "$work/$name"
    # Not every tar on Windows can read .xz, but Python can.
    case $url in
    *.xz) "$python" -c 'import lzma, shutil, sys
shutil.copyfileobj(lzma.open(sys.argv[1]), sys.stdout.buffer)' "$out/downloads/${url##*/}" ;;
    *) cat "$out/downloads/${url##*/}" ;;
    esac >"$work/$name.tar"
    tar -xf "$work/$name.tar" -C "$work/$name" --strip-components 1
    rm "$work/$name.tar"
    mkdir -p "$out/licenses/$name"
    for text in "$@"; do
        cp "$work/$name/$text" "$out/licenses/$name/"
    done
    about[${#about[@]}]="$name $version, $terms, $url"
}
about=()

windows=
python=python3
case $(uname -s) in
MINGW* | MSYS*)
    windows=yes
    python=python
    # Git has a link.exe of its own, which is something else.
    compiler=$(command -v cl) || fail "Microsoft's compiler is not set up"
    PATH=$(dirname "$compiler"):$PATH
    export CC=cl CXX=cl
    fetch 3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6 \
        https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/win64/nasm-2.16.03-win64.zip
    "$python" -m zipfile -e "$out/downloads/nasm-2.16.03-win64.zip" "$work"
    PATH=$work/nasm-2.16.03:$PATH
    prefix=$(cygpath -m "$out")
    ;;
*)
    # Its OpenMP library is the one that macOS has, and not under the GPL.
    export CC=clang CXX=clang++
    prefix=$out
    ;;
esac
export PKG_CONFIG_PATH=$out/lib/pkgconfig
fetch 5d9174368bcbd90902a8283311ac28f8d8a4aca7e0a01a8da4d547917add3cf2 \
    https://github.com/mesonbuild/meson/releases/download/1.13.1/meson-1.13.1.tar.gz
tar -xf "$out/downloads/meson-1.13.1.tar.gz" -C "$work"

build() {
    local name=$1 from=$2
    shift 2
    cmake -S "$from" -B "$work/$name-build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_PREFIX_PATH="$prefix" \
        -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded \
        -DCMAKE_POLICY_DEFAULT_CMP0091=NEW "$@"
    cmake --build "$work/$name-build"
    cmake --install "$work/$name-build"
}

# --- Parts of LibRaw ---

unpack zlib 1.4 Zlib 02dd159783677a749c04adbdd02b55b8a2bcc7e054f51b76b549199a916ad584 \
    https://github.com/madler/zlib/releases/download/v1.4/zlib-1.4.tar.gz LICENSE
build zlib "$work/zlib" -DZLIB_BUILD_SHARED=OFF -DZLIB_BUILD_TESTING=OFF

unpack libjpeg-turbo 3.2.2 "IJG AND Zlib AND BSD-3-Clause" \
    6d47c2b56790451c118a7a5d6a905c7a0f0ca51ba7adeaf5321f576d95ed385a \
    https://github.com/libjpeg-turbo/libjpeg-turbo/releases/download/3.2.2/libjpeg-turbo-3.2.2.tar.gz \
    LICENSE.md README.ijg
build libjpeg-turbo "$work/libjpeg-turbo" -DENABLE_SHARED=OFF -DWITH_JPEG8=ON \
    -DWITH_TURBOJPEG=OFF -DWITH_TOOLS=OFF -DWITH_TESTS=OFF

# --- LibRaw ---

unpack libraw 0.22.3 "LGPL-2.1-only OR CDDL-1.0" \
    789f3c33466210a1a0907f747a97c715d21bbf4af712f257fcbbd90111b227e4 \
    https://www.libraw.org/data/LibRaw-0.22.3.tar.gz COPYRIGHT LICENSE.LGPL LICENSE.CDDL
# The parts are given by name, so that they cannot be the system's. With -O3, LibRaw
# took much longer to unpack CR3 files than with -O2; this was measured on macOS.
if [ -n "$windows" ]; then
    zlib=$(cd "$out/lib" && ls libz*.lib) jpeg=jpeg-static.lib
    # LLVM's OpenMP library, as elsewhere. Microsoft's could not be passed on.
    llvm=$(cygpath -m "$PROGRAMFILES/LLVM")
    options=(-DCMAKE_CXX_COMPILER="$llvm/bin/clang-cl.exe" -DOpenMP_CXX_FLAGS=-openmp
        -DOpenMP_CXX_LIB_NAMES=libomp -DOpenMP_libomp_LIBRARY="$llvm/lib/libomp.lib"
        -DCMAKE_CXX_FLAGS_RELEASE="-O2 -clang:-O2 -DNDEBUG")
    mkdir -p "$out/bin"
    cp "$llvm/bin/libomp.dll" "$out/bin/"
    omp=$out/bin/libomp.dll
    origin="as built by the LLVM project, from the LLVM that the build computer has installed"
    version=$("$llvm/bin/clang-cl" --version)
else
    zlib=libz.a jpeg=libjpeg.a
    options=(-DCMAKE_CXX_FLAGS_RELEASE="-O2 -DNDEBUG")
    version=$(clang --version)
    library=$(clang -print-file-name=libomp.so.5)
    [ ! -f "$library" ] || cp -L "$library" "$out/lib/"
    omp=$out/lib/libomp.so.5
    package=$(dpkg -S "$(readlink -f "$library")" 2>/dev/null | cut -d: -f1) || package=
    origin="as built by Ubuntu, from its package ${package:-libomp5} $(dpkg-query -W -f '${Version}' "${package:-libomp5}" 2>/dev/null)"
fi
version=$(sed -n 's/.*clang version \([0-9.]*\).*/\1/p' <<<"$version")
# The one library that is not built here: it comes ready with the compiler of
# the build computer. So the log and the package say exactly which one it is.
[ -f "$omp" ] || fail "the OpenMP library was not found"
omp_sum=$(sha256sum "$omp" | cut -d' ' -f1)
echo "OpenMP library: $(basename "$omp") $version, $origin, SHA-256 $omp_sum"
llvm_text=openmp/LICENSE.TXT
fetch fdad1758a9e1f9d5a81e18879b3406772115edc92c24bfa36b70c654f325e8e4 \
    "https://raw.githubusercontent.com/llvm/llvm-project/llvmorg-20.1.8/$llvm_text"
mkdir -p "$out/licenses/libomp"
cp "$out/downloads/LICENSE.TXT" "$out/licenses/libomp/"
about[${#about[@]}]="libomp $version, Apache-2.0 WITH LLVM-exception AND NCSA, https://github.com/llvm/llvm-project/releases/tag/llvmorg-$version ($origin; SHA-256 as it came: $omp_sum)"
build libraw "$here/native" ${options[@]+"${options[@]}"} -DSOURCE="$prefix/work/libraw" \
    -DZLIB_LIBRARY="$prefix/lib/$zlib" -DJPEG_LIBRARY="$prefix/lib/$jpeg"

# --- libheif ---

unpack libde265 1.1.3 LGPL-3.0-or-later \
    554228bd17788c99a7e63b37ab5634722190e6e2bf60c1dcb01cef328e133905 \
    https://github.com/strukturag/libde265/releases/download/v1.1.3/libde265-1.1.3.tar.gz COPYING
build libde265 "$work/libde265" -DENABLE_SDL=OFF

unpack dav1d 1.6.0 BSD-2-Clause bf6e056c1260cd0de03bacc41a49c738809750c7c3544ec2629070dc512562b7 \
    https://downloads.videolan.org/pub/videolan/dav1d/1.6.0/dav1d-1.6.0.tar.xz COPYING
"$python" "$work/meson-1.13.1/meson.py" setup "$work/dav1d-build" "$work/dav1d" \
    --prefix "$prefix" --libdir lib --buildtype release --default-library shared \
    -Denable_tools=false -Denable_tests=false -Db_vscrt=mt
"$python" "$work/meson-1.13.1/meson.py" install -C "$work/dav1d-build"

unpack libheif 1.23.7 LGPL-3.0-or-later \
    f7483e818503ea6224c8863e4a56ac02c7089021a98472c811c12aa19faf2475 \
    https://github.com/strukturag/libheif/releases/download/v1.23.7/libheif-1.23.7.tar.gz COPYING
heif_options=(-DENABLE_PLUGIN_LOADING=OFF -DWITH_LIBDE265=ON -DWITH_DAV1D=ON
    -DWITH_DAV1D_PLUGIN=OFF -DBUILD_TESTING=OFF -DBUILD_DOCUMENTATION=OFF)
for part in X265 X264 KVAZAAR UVG266 VVDEC VVENC OpenH264_DECODER AOM_DECODER AOM_ENCODER SvtEnc \
    RAV1E JPEG_DECODER JPEG_ENCODER OpenJPEG_DECODER OpenJPEG_ENCODER OPENJPH_ENCODER \
    FFMPEG_DECODER UNCOMPRESSED_CODEC HEADER_COMPRESSION LIBSHARPYUV EXAMPLES GDK_PIXBUF; do
    heif_options+=("-DWITH_$part=OFF")
done
build libheif "$work/libheif" "${heif_options[@]}"

# --- What they are ---

printf '%s\n' "${about[@]}" >"$out/licenses/About.txt"
rm -rf "$work"

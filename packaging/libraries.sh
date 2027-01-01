# Builds the C libraries of the app for macOS $minimum. bundle.sh reads this file.
#
# They are made from the official source archives, each checked by its SHA-256,
# since those of a package manager only run on the macOS they were made on. Each
# gets a folder, $libraries/<name>/<version>, like a package manager's. Nothing in
# here is under the GPL alone: libheif can only read, HEIC with libde265 and AVIF
# with dav1d, as what it writes HEIC with, x265, is.

libraries=$target/libraries
# Rust, cc, cmake and the linker all go by this.
export MACOSX_DEPLOYMENT_TARGET=$minimum
# Nothing of a package manager gets in.
pkg_paths=
prefixes=

# start <name> <version> <terms> <SHA-256> <address> <license file>...
# Unpacks the source into $source, and makes the folder $prefix.
start() {
    local name=$1 version=$2 terms=$3 sum=$4 url=$5 text
    shift 5
    source=$work/build/$name
    prefix=$libraries/$name/$version
    echo "Building $name $version"
    fetch "$sum" "$url"
    mkdir -p "$source" "$prefix"
    tar -xf "$target/downloads/$sum" -C "$source" --strip-components 1 ${parts[@]+"${parts[@]}"}
    for text in "$@"; do
        cp "$source/$text" "$prefix/"
    done
    pkg_paths=${pkg_paths:+$pkg_paths:}$prefix/lib/pkgconfig
    prefixes=${prefixes:+$prefixes;}$prefix
    # As a package manager describes its packages.
    cat >"$prefix/sbom.spdx.json" <<JSON
{"packages": [{"SPDXID": "SPDXRef-Archive-$name-src", "versionInfo": "$version",
  "licenseConcluded": "$terms", "downloadLocation": "$url"}]}
JSON
}

# A function that came after $minimum is an error. Messages name source files
# without the folder.
flags="-Werror=unguarded-availability-new \"-ffile-prefix-map=$work=.\""

# With -O3, LibRaw takes much longer to unpack CR3 files than with -O2.
build() {
    local from=$1
    shift
    PKG_CONFIG_LIBDIR=$pkg_paths quietly cmake -S "$from" -B "$source-build" \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_C_FLAGS_RELEASE="-O2 -DNDEBUG" \
        -DCMAKE_CXX_FLAGS_RELEASE="-O2 -DNDEBUG" \
        -DCMAKE_INSTALL_PREFIX="$prefix" \
        -DCMAKE_INSTALL_LIBDIR=lib \
        -DCMAKE_INSTALL_NAME_DIR="$prefix/lib" \
        -DCMAKE_PREFIX_PATH="$prefixes" \
        -DCMAKE_IGNORE_PREFIX_PATH="/opt/homebrew;/usr/local;/opt/local" \
        -DCMAKE_C_FLAGS="$flags" \
        -DCMAKE_CXX_FLAGS="$flags" "$@"
    quietly cmake --build "$source-build" --parallel "$jobs"
    quietly cmake --install "$source-build"
}

build_libraries() {
    local parts=() ninja part
    rm -rf "$libraries"
    mkdir "$work/build"

    start jpeg-turbo 3.2.2 "IJG AND Zlib AND BSD-3-Clause" \
        6d47c2b56790451c118a7a5d6a905c7a0f0ca51ba7adeaf5321f576d95ed385a \
        https://github.com/libjpeg-turbo/libjpeg-turbo/releases/download/3.2.2/libjpeg-turbo-3.2.2.tar.gz \
        LICENSE.md README.ijg
    mv "$prefix/README.ijg" "$prefix/LICENSE.ijg"
    build "$source" -DENABLE_STATIC=OFF -DWITH_JPEG8=ON -DWITH_TURBOJPEG=OFF \
        -DWITH_TOOLS=OFF -DWITH_TESTS=OFF

    # Of LLVM, only what this library needs.
    parts=('*/openmp' '*/runtimes' '*/cmake' '*/llvm/cmake' '*/llvm/utils/llvm-lit' '*/third-party/unittest')
    start libomp 23.1.8 "Apache-2.0 WITH LLVM-exception AND NCSA" \
        3c29e3e3f31b01df916fabbbf3590bb1901e6e88f96daa1891f9722a33916433 \
        https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.8/llvm-project-23.1.8.src.tar.xz \
        openmp/LICENSE.TXT
    parts=()
    build "$source/runtimes" -DLLVM_ENABLE_RUNTIMES=openmp -DLIBOMP_INSTALL_ALIASES=OFF \
        -DOPENMP_ENABLE_OMPT_TOOLS=OFF
    local omp=$prefix

    start libraw 0.22.3 "LGPL-2.1-only OR CDDL-1.0" \
        789f3c33466210a1a0907f747a97c715d21bbf4af712f257fcbbd90111b227e4 \
        https://www.libraw.org/data/LibRaw-0.22.3.tar.gz COPYRIGHT LICENSE.LGPL LICENSE.CDDL
    build "$root/packaging/native" -DSOURCE="$source" \
        -DOpenMP_CXX_FLAGS="-Xclang -fopenmp \"-I$omp/include\"" \
        -DOpenMP_CXX_LIB_NAMES=omp -DOpenMP_omp_LIBRARY="$omp/lib/libomp.dylib"
    mkdir -p "$prefix/lib/pkgconfig"
    cat >"$prefix/lib/pkgconfig/libraw_r.pc" <<PC
prefix=$prefix
Name: libraw
Description: Raw image decoder library (thread-safe)
Version: 0.22.3
Libs: -L\${prefix}/lib -lraw_r
Cflags: -I\${prefix}/include/libraw -I\${prefix}/include
PC

    start libde265 1.1.3 LGPL-3.0-or-later \
        554228bd17788c99a7e63b37ab5634722190e6e2bf60c1dcb01cef328e133905 \
        https://github.com/strukturag/libde265/releases/download/v1.1.3/libde265-1.1.3.tar.gz COPYING
    build "$source" -DENABLE_SDL=OFF

    start dav1d 1.6.0 BSD-2-Clause \
        5df52713ac44bb3465aa423ff6000974a783ff09d6b0bff4099488ea30bdc061 \
        https://code.videolan.org/videolan/dav1d/-/archive/1.6.0/dav1d-1.6.0.tar.bz2 COPYING
    # Its build needs two tools of its own.
    fetch 5d9174368bcbd90902a8283311ac28f8d8a4aca7e0a01a8da4d547917add3cf2 \
        https://github.com/mesonbuild/meson/releases/download/1.13.1/meson-1.13.1.tar.gz
    fetch c99048673aa765960a99cf10c6ddb9f1fad506099ff0a0e137ad8960a88f321b \
        https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-mac.zip
    tar -xf "$target/downloads/5d9174368bcbd90902a8283311ac28f8d8a4aca7e0a01a8da4d547917add3cf2" \
        -C "$work/build"
    mkdir "$work/build/ninja"
    ninja=$work/build/ninja/ninja
    tar -xf "$target/downloads/c99048673aa765960a99cf10c6ddb9f1fad506099ff0a0e137ad8960a88f321b" \
        -C "$work/build/ninja"
    NINJA=$ninja PKG_CONFIG_LIBDIR=$pkg_paths quietly python3 "$work/build/meson-1.13.1/meson.py" \
        setup "$source-build" "$source" --prefix "$prefix" --libdir lib --buildtype release \
        --default-library shared -Denable_tools=false -Denable_tests=false \
        "-Dc_args=['-Werror=unguarded-availability-new', '-ffile-prefix-map=$work=.']"
    quietly "$ninja" -j "$jobs" -C "$source-build"
    NINJA=$ninja quietly python3 "$work/build/meson-1.13.1/meson.py" install -C "$source-build"

    start libheif 1.23.7 LGPL-3.0-or-later \
        f7483e818503ea6224c8863e4a56ac02c7089021a98472c811c12aa19faf2475 \
        https://github.com/strukturag/libheif/releases/download/v1.23.7/libheif-1.23.7.tar.gz COPYING
    local options=(-DENABLE_PLUGIN_LOADING=OFF -DWITH_LIBDE265=ON -DWITH_DAV1D=ON
        -DWITH_DAV1D_PLUGIN=OFF -DBUILD_TESTING=OFF -DBUILD_DOCUMENTATION=OFF)
    for part in X265 X264 KVAZAAR UVG266 VVDEC VVENC OpenH264_DECODER AOM_DECODER AOM_ENCODER \
        SvtEnc RAV1E JPEG_DECODER JPEG_ENCODER OpenJPEG_DECODER OpenJPEG_ENCODER OPENJPH_ENCODER \
        FFMPEG_DECODER UNCOMPRESSED_CODEC HEADER_COMPRESSION LIBSHARPYUV EXAMPLES GDK_PIXBUF; do
        options+=("-DWITH_$part=OFF")
    done
    build "$source" "${options[@]}"

    # pkg-config takes an unmarked space in a path for its end.
    sed -i '' -E '/^prefix=/s/[^A-Za-z0-9_.=/+-]/\\&/g' "$libraries"/*/*/lib/pkgconfig/*.pc
    printf '%s\n' "$pkg_paths" >"$libraries/pkg-config"
    printf '%s\n' "$recipe" >"$libraries/recipe"
    rm -rf "$work/build"
}

jobs=${CARGO_BUILD_JOBS:-$(sysctl -n hw.ncpu)}
# Built again when anything in here changes.
recipe=$(printf '%s\n' "$minimum" "$(clang --version | head -1)" "$(cmake --version | head -1)" &&
    cat "$root/packaging/libraries.sh" "$root/packaging/native/CMakeLists.txt" | shasum -a 256)
if [ "$(cat "$libraries/recipe" 2>/dev/null)" != "$recipe" ]; then
    build_libraries
fi
# Instead of the folders that pkg-config looks in otherwise.
PKG_CONFIG_LIBDIR=$(cat "$libraries/pkg-config")
export PKG_CONFIG_LIBDIR
unset PKG_CONFIG_PATH

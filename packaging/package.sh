#!/bin/bash
# Builds the package for the computer it runs on, Windows or Linux:
# package.sh <folder that native.sh made>
#
# It goes into target/package/ and is checked there. On Windows this runs in Git's
# bash. macOS has bundle.sh.
set -euo pipefail

native=$(cd "${1:?usage: package.sh <folder that native.sh made>}" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
name="Ben's Photo Culler"
target=${CARGO_TARGET_DIR:-$root/target}

fail() {
    echo "package.sh: $*" >&2
    exit 1
}

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
[ -n "$version" ] || fail "Cargo.toml has no version"
triple=$(rustc -vV | sed -n 's/^host: //p')
home=$HOME
flags=()
case $triple in
x86_64-pc-windows-msvc)
    system=windows
    home=$(cygpath -w "$HOME")
    # .cargo/config.toml does not count beside the flags below.
    flags+=(-C target-feature=+crt-static)
    ;;
x86_64-unknown-linux-gnu) system=linux ;;
*) fail "there is no package for $triple" ;;
esac

# --- Licenses of the Rust packages, before what takes long ---

texts=$target/downloads
mkdir -p "$texts"
while read -r sum url; do
    [ -f "$texts/$sum" ] || curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 \
        -o "$texts/$sum" "$url" || fail "cannot fetch $url"
    [ "$(sha256sum "$texts/$sum" | cut -d ' ' -f 1)" = "$sum" ] ||
        fail "$url is not the file that was expected"
done < <(sed -n 's/^text: //p' packaging/crate-licenses.txt)
# It asks cargo about packages that only tests use, too, and may not fetch them.
cargo fetch --locked --target "$triple"
perl packaging/crate-licenses.pl packaging/crate-licenses.txt "$texts" "$triple" \
    >"$target/Crates.txt" ||
    fail "the licenses of the Rust packages are not complete: see packaging/crate-licenses.txt"

# --- Programs ---

# Messages of the programs name source files; without this, by their place in
# the home folder.
flags+=("--remap-path-prefix=$home=~")
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f' && echo "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS
CULLER_NATIVE=$native cargo build --release --locked -p culler-app --bins

title=Bens-Photo-Culler-$version-$system-x86_64
folder=$target/package/$title
licenses=$folder/Licenses
rm -rf "$target/package"
mkdir -p "$licenses"

# --- Libraries ---

if [ $system = windows ]; then
    cp "$target/release/culler-app.exe" "$folder/$name.exe"
    cp "$target/release/culler-decoder.exe" "$folder/"
    libraries=(heif.dll libde265.dll dav1d.dll raw_r.dll libomp.dll)
    for library in "${libraries[@]}"; do
        cp "$native/bin/$library" "$folder/"
    done
else
    cp "$target/release/culler-app" "$target/release/culler-decoder" "$folder/"
    mkdir "$folder/lib"
    libraries=(libheif.so.1 libde265.so.0 libdav1d.so.7 libraw_r.so.25 libomp.so.5)
    for library in "${libraries[@]}"; do
        cp -L "$native/lib/$library" "$folder/lib/"
        chmod 644 "$folder/lib/$library"
        patchelf --set-rpath '$ORIGIN' "$folder/lib/$library"
    done
    patchelf --set-rpath '$ORIGIN/lib' "$folder/culler-app" "$folder/culler-decoder"
    cp icon.svg packaging/linux/add-to-menu.sh "$folder/"
fi

# --- Licenses ---

cp LICENSE LICENSING.md "$target/Crates.txt" "$licenses/"
for part in "$native"/licenses/*/; do
    mkdir -p "$licenses/$(basename "$part")"
    cp "$part"/* "$licenses/$(basename "$part")/"
done

about() {
    grep "^$1 " "$native/licenses/About.txt" || fail "native.sh says nothing about $1"
}
{
    for library in "${libraries[@]}"; do
        case $library in
        *heif*) part=libheif ;;
        *de265*) part=libde265 ;;
        *dav1d*) part=dav1d ;;
        *raw*) part=libraw ;;
        *omp*) part=libomp ;;
        esac
        printf '%s: %s\n' "$library" "$(about $part)"
    done
    for part in zlib libjpeg-turbo; do
        printf '%s: %s\n' "${libraries[3]}" "$(about $part)"
    done
    printf '\n%s\n' "This software is based in part on the work of the Independent JPEG Group."
    printf '\n%s\n' "Of the licenses that LibRaw offers, this app uses the LGPL."
    [ $system != windows ] ||
        printf '\n%s\n' "The programs and libraries contain the C and C++ runtime of Microsoft's compiler."
} >"$licenses/Libraries.txt"
# The one library that native.sh does not build: the log says which it is, also
# when the libraries were kept from an earlier run.
echo "OpenMP library: $(about libomp)"

repository=$(sed -n 's/^const REPOSITORY: &str = "\(.*\)";$/\1/p' crates/culler-app/src/update.rs)
[ -n "$repository" ] || fail "update.rs does not name the repository"
sed "s|REPOSITORY|https://github.com/$repository|" packaging/$system/sources.txt >"$licenses/Sources.txt"

# Rust's own library is in both programs.
notices=$(find "$(rustc --print sysroot)/share/doc" -name COPYRIGHT-library.html | head -1)
[ -n "$notices" ] || fail "Rust came without the licenses of its library"
mkdir "$licenses/rust"
cp "$notices" "$licenses/rust/"
for text in "$(dirname "$notices")"/licenses/*.txt; do
    ! grep -qF "$(basename "$text" .txt)" "$notices" || cp "$text" "$licenses/rust/"
done

# --- Package ---

packaging/check-package.sh "$folder"
cd "$target/package"
if [ $system = windows ]; then
    python -m zipfile -c "$title.zip" "$title"
else
    tar --owner=0 --group=0 --sort=name -czf "$title.tar.gz" "$title"
fi
ls -l "$target/package"

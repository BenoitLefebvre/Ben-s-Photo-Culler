#!/bin/bash
# Builds "Ben's Photo Culler.app" into target/bundle/, for Macs with the same
# processor and macOS $minimum or later.
#
# The first time, it fetches and builds the libraries that the app needs, and
# fetches a few license texts. It keeps all that in the target folder.
#
# CULLER_SIGN_IDENTITY: the certificate to sign with, as `security find-identity
# -v -p codesigning` lists it. Without one, the signature is good for one build.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
name="Ben's Photo Culler"
identifier=app.benphotoculler
identity=${CULLER_SIGN_IDENTITY:--}
target=${CARGO_TARGET_DIR:-$root/target}
# The oldest macOS that the app is for. check.sh looks for anything in it that is
# newer, so a lower number needs no more than a try, and a Mac that has that version.
minimum=14.0

fail() {
    echo "bundle.sh: $*" >&2
    exit 1
}

# Runs a command whose output matters only if it fails.
quietly() {
    local output
    output=$("$@" 2>&1) || fail "$1 failed: $output"
}

for tool in cargo rsvg-convert iconutil install_name_tool codesign vtool cmake pkg-config curl python3 clang; do
    command -v $tool >/dev/null || fail "$tool is missing"
done

cd "$root"
mkdir -p "$target/bundle" "$target/downloads"
target=$(cd "$target" && pwd)
work=$(mktemp -d "$target/bundle/new.XXXXXX")
trap 'rm -rf "$work"' EXIT

has_sum() {
    [ "$(shasum -a 256 "$1" | cut -d ' ' -f 1)" = "$2" ]
}

# Makes sure that the file with this SHA-256 is in downloads/, named by it.
fetch() {
    local sum=$1 url=$2 file=$target/downloads/$1
    if [ -f "$file" ]; then
        ! has_sum "$file" "$sum" || return 0
        echo "Fetching $(basename "$url") again: the file in downloads/ is damaged"
    fi
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$work/download" "$url" ||
        fail "cannot fetch $url"
    has_sum "$work/download" "$sum" || fail "$url is not the file that was expected"
    mv -f "$work/download" "$file"
}

# --- Libraries to build with ---

. packaging/libraries.sh

# --- Programs ---

# Messages of the programs name source files; without this, by their place in
# the home folder.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"
cargo build --release --locked -p culler-app --bins

app=$work/$name.app
contents=$app/Contents
frameworks=$contents/Frameworks
licenses=$contents/Resources/Licenses
programs=("$contents/MacOS/culler-app" "$contents/MacOS/culler-decoder")
mkdir -p "$contents/MacOS" "$frameworks" "$licenses" "$work/sources"
for program in "${programs[@]}"; do
    cp "$target/release/$(basename "$program")" "$program"
done

# --- Libraries ---

# What a program or library asks for, except what comes with macOS.
references() {
    local own
    own=$(otool -D "$1" | sed 1d)
    otool -L "$1" | sed -n 's/^[[:space:]]\(.*\) (compatibility .*/\1/p' |
        while IFS= read -r reference; do
            case $reference in
            "$own" | /usr/lib/* | /System/*) ;;
            *) printf '%s\n' "$reference" ;;
            esac
        done
}

search_paths() {
    otool -l "$1" | sed -n '/LC_RPATH/,/path /s/^ *path \(.*\) (offset .*/\1/p'
}

# The file that `reference` stands for in the library `from`.
resolve() {
    local reference=$1 from=$2 folder path
    folder=$(dirname "$from")
    case $reference in
    /*) printf '%s\n' "$reference" ;;
    @loader_path/*) printf '%s\n' "$folder/${reference#@loader_path/}" ;;
    @rpath/*)
        while IFS= read -r path; do
            path=${path/#@loader_path/$folder}/${reference#@rpath/}
            if [ -f "$path" ]; then
                printf '%s\n' "$path"
                return
            fi
        done < <(search_paths "$from")
        ;;
    esac
}

# Copies the libraries that `from` needs, and those that they need.
collect() {
    local from=$1 needed reference source leaf
    needed=$(references "$from")
    while IFS= read -r reference; do
        [ -n "$reference" ] || continue
        source=$(resolve "$reference" "$from")
        [ -f "$source" ] || fail "$from needs $reference, which is not there"
        source=$(realpath "$source")
        # One of a package manager could be made for this macOS only.
        case $source in
        "$(realpath "$libraries")"/*) ;;
        *) fail "$from needs $source, which libraries.sh did not build" ;;
        esac
        leaf=$(basename "$reference")
        if [ -f "$frameworks/$leaf" ]; then
            [ "$(cat "$work/sources/$leaf")" = "$source" ] || fail "there are two different $leaf"
            continue
        fi
        # Two copies of one library would each have their own state.
        ! grep -qxF -- "$source" "$work"/sources/* 2>/dev/null ||
            fail "$source is needed under two names, one of them $leaf"
        cp "$source" "$frameworks/$leaf"
        chmod 644 "$frameworks/$leaf"
        printf '%s\n' "$source" >"$work/sources/$leaf"
        collect "$source"
    done <<<"$needed"
}

# Makes a copy look for its libraries inside the app only.
redirect() {
    local file=$1 item
    local changes=()
    while IFS= read -r item; do
        [ -n "$item" ] && changes+=(-change "$item" "@rpath/$(basename "$item")")
    done <<<"$(references "$file")"
    while IFS= read -r item; do
        [ -n "$item" ] && changes+=(-delete_rpath "$item")
    done <<<"$(search_paths "$file")"
    case $file in
    *.dylib) changes+=(-id "@rpath/$(basename "$file")") ;;
    *) changes+=(-add_rpath "@executable_path/../Frameworks") ;;
    esac
    quietly install_name_tool "${changes[@]}" "$file"
}

for program in "${programs[@]}"; do
    collect "$target/release/$(basename "$program")"
done
for file in "${programs[@]}" "$frameworks"/*.dylib; do
    redirect "$file"
done

# --- Licenses ---

cp LICENSE LICENSING.md "$licenses/"

# The folder of the package that a library came from holds its license, and a
# list of what it was made from.
for source in "$work"/sources/*; do
    package=$(dirname "$(dirname "$(cat "$source")")")
    title=$(basename "$(dirname "$package")")
    mkdir -p "$licenses/$title"
    find "$package" -maxdepth 1 -type f \
        \( -iname 'COPY*' -o -iname 'LICEN*' -o -iname 'NOTICE*' -o -iname 'PATENTS*' \) \
        -exec cp {} "$licenses/$title/" \;
    [ -n "$(find "$licenses/$title" -type f)" ] || fail "$title has no license text"
    terms=$(/usr/bin/perl -MJSON::PP -0777 -ne '
        for (@{decode_json($_)->{packages}}) {
            print "$_->{versionInfo}, $_->{licenseConcluded}, $_->{downloadLocation}"
                if $_->{SPDXID} =~ /^SPDXRef-Archive-.*-src$/;
        }' "$package/sbom.spdx.json") || fail "$title does not say which license it has"
    if [ "$title" = libomp ]; then
        # The text has both, the second for older parts.
        grep -q 'Apache License v2.0 with LLVM Exceptions' "$licenses/$title/LICENSE.TXT" &&
            grep -q 'University of Illinois/NCSA' "$licenses/$title/LICENSE.TXT" ||
            fail "libomp has another license than before: see its text, and change its terms in libraries.sh"
    fi
    printf '%s: %s %s\n' "$(basename "$source")" "$title" "$terms"
done >"$licenses/Libraries.txt"
if [ -d "$licenses/jpeg-turbo" ]; then
    printf '\n%s\n' "This software is based in part on the work of the Independent JPEG Group." \
        >>"$licenses/Libraries.txt"
fi
printf '\n%s\n' "Of the licenses that LibRaw offers, this app uses the LGPL." >>"$licenses/Libraries.txt"

repository=$(sed -n 's/^const REPOSITORY: &str = "\(.*\)";$/\1/p' crates/culler-app/src/update.rs)
[ -n "$repository" ] || fail "update.rs does not name the repository"
sed "s|REPOSITORY|https://github.com/$repository|" packaging/sources.txt >"$licenses/Sources.txt"

while read -r sum url; do
    fetch "$sum" "$url"
done < <(sed -n 's/^text: //p' packaging/crate-licenses.txt)
packaging/crate-licenses.pl packaging/crate-licenses.txt "$target/downloads" \
    "$(rustc -vV | sed -n 's/^host: //p')" >"$licenses/Crates.txt" ||
    fail "the licenses of the Rust packages are not complete: see packaging/crate-licenses.txt"

# Rust's own library is in both programs.
notices=$(find "$(rustc --print sysroot)/share/doc" -name COPYRIGHT-library.html | head -1)
[ -n "$notices" ] || fail "Rust came without the licenses of its library"
mkdir "$licenses/rust"
cp "$notices" "$licenses/rust/"
for text in "$(dirname "$notices")"/licenses/*.txt; do
    ! grep -qF "$(basename "$text" .txt)" "$notices" || cp "$text" "$licenses/rust/"
done
[ -s "$licenses/rust/MIT.txt" ] && [ -s "$licenses/rust/Apache-2.0.txt" ] ||
    fail "Rust came without the license texts of its library"
chmod -R u+w "$licenses"

# --- Icon and description ---

# The drawing goes on the background, 862 of 1024 wide: its ring then keeps a
# margin inside the square.
{
    sed '/bundle.sh puts icon.svg here/,$d' packaging/icon-background.svg
    sed '1s/<svg /<svg x="81" y="81" width="862" height="862" /' icon.svg
    echo '</svg>'
} >"$work/icon.svg"
# No images of 16 and 32 pixels for ordinary screens: macOS 27 puts those on a
# gray plate, whatever their shape, but makes good ones from the others.
iconset=$work/AppIcon.iconset
mkdir "$iconset"
draw() {
    rsvg-convert -w "$2" -h "$2" "$1" -o "$iconset/icon_$3.png"
}
draw packaging/icon-small.svg 32 16x16@2x
draw "$work/icon.svg" 64 32x32@2x
for size in 128 256 512; do
    draw "$work/icon.svg" $size ${size}x$size
    draw "$work/icon.svg" $((size * 2)) ${size}x$size@2x
done
iconutil -c icns -o "$contents/Resources/AppIcon.icns" "$iconset"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
[ -n "$version" ] || fail "Cargo.toml has no version"
cp packaging/Info.plist "$contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$contents/Info.plist"
plutil -replace LSMinimumSystemVersion -string "$minimum" "$contents/Info.plist"

# --- Signature ---

# Every change above breaks a signature, and that of the app covers the others.
# No time stamp, since Apple's server would have to be asked for it.
sign() {
    quietly codesign --force --sign "$identity" --timestamp=none "$@"
}
xattr -cr "$app"
for file in "$frameworks"/*.dylib; do
    sign "$file"
done
sign --identifier "$identifier.decoder" "$contents/MacOS/culler-decoder"
sign "$app"

packaging/check.sh "$app"

rm -rf "$target/bundle/$name.app"
mv "$app" "$target/bundle/"
echo "Built for macOS $minimum or later: $target/bundle/$name.app"
if [ "$identity" = - ]; then
    echo "Signed for this build only: after the next one, macOS asks again for access to drives and folders."
fi

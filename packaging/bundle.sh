#!/bin/bash
# Builds "Ben's Photo Culler.app" into target/bundle/, for use on this Mac.
#
# CULLER_SIGN_IDENTITY: the certificate to sign with, as `security find-identity
# -v -p codesigning` lists it. Without one, the signature is good for one build.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
name="Ben's Photo Culler"
identifier=app.benphotoculler
identity=${CULLER_SIGN_IDENTITY:--}
target=${CARGO_TARGET_DIR:-$root/target}

fail() {
    echo "bundle.sh: $*" >&2
    exit 1
}

# Runs a command whose output matters only if it fails.
quietly() {
    local output
    output=$("$@" 2>&1) || fail "$1 failed: $output"
}

for tool in cargo rsvg-convert iconutil install_name_tool codesign vtool; do
    command -v $tool >/dev/null || fail "$tool is missing"
done

cd "$root"
cargo build --release --locked -p culler-app --bins

mkdir -p "$target/bundle"
work=$(mktemp -d "$target/bundle/new.XXXXXX")
trap 'rm -rf "$work"' EXIT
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
        leaf=$(basename "$reference")
        if [ -f "$frameworks/$leaf" ]; then
            [ "$(cat "$work/sources/$leaf")" = "$source" ] || fail "there are two different $leaf"
            continue
        fi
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
            print "$_->{versionInfo}, $_->{licenseConcluded}" if $_->{SPDXID} =~ /^SPDXRef-Archive-.*-src$/;
        }' "$package/sbom.spdx.json") || fail "$title does not say which license it has"
    printf '%s: %s %s\n' "$(basename "$source")" "$title" "$terms"
done >"$licenses/Libraries.txt"
chmod -R u+w "$licenses"

# --- Icon and description ---

iconset=$work/AppIcon.iconset
mkdir "$iconset"
for size in 16 32 128 256 512; do
    rsvg-convert -w $size -h $size icon.svg -o "$iconset/icon_${size}x$size.png"
    rsvg-convert -w $((size * 2)) -h $((size * 2)) icon.svg -o "$iconset/icon_${size}x$size@2x.png"
done
iconutil -c icns -o "$contents/Resources/AppIcon.icns" "$iconset"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
[ -n "$version" ] || fail "Cargo.toml has no version"
minimum=$(for file in "${programs[@]}" "$frameworks"/*.dylib; do
    vtool -show-build "$file"
done | awk '$1 == "minos" { print $2 }' | sort -V | tail -1)
current=$(sw_vers -productVersion)
[ "$(printf '%s\n' "$minimum" "$current" | sort -V | tail -1)" = "$current" ] ||
    fail "the libraries need macOS $minimum, but this Mac has $current"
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

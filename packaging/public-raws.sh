#!/bin/bash
# Fetches the RAW files for the test of public files: public-raws.sh <folder>
#
# What is there already is not fetched again. CULLER_PUBLIC_RAWS=<folder> then names
# it for `cargo test -p culler-develop --test public_raws -- --ignored`.
set -euo pipefail

out=${1:?usage: public-raws.sh <folder>}
list=$(dirname "$0")/../crates/culler-develop/tests/public_raws/files.txt
mkdir -p "$out"

fail() {
    echo "public-raws.sh: $*" >&2
    exit 1
}

has_sum() {
    local sum
    if command -v sha256sum >/dev/null; then sum=$(sha256sum <"$1"); else sum=$(shasum -a 256 <"$1"); fi
    [ "${sum%% *}" = "$2" ]
}

while read -r name sum license url; do
    case $name in '' | '#'*) continue ;; esac
    file=$out/$name
    [ ! -f "$file" ] || ! has_sum "$file" "$sum" || continue
    echo "fetching $name, $license"
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 --user-agent curl \
        -o "$file.part" "$url" || fail "cannot fetch $url"
    has_sum "$file.part" "$sum" || fail "$url is not the file that was expected"
    mv "$file.part" "$file"
    # The site is run by volunteers.
    sleep 2
done < <(tr -d '\r' <"$list")

#!/bin/bash
# Checks a finished folder for Windows or Linux: check-package.sh <folder>
#
# Its programs may only need what is in it or comes with the system, and every part
# needs its license. Prints every fault it finds. Needs clang's llvm-objdump on
# Windows, and binutils on Linux.
set -uo pipefail

folder=${1:?usage: check-package.sh <folder>}
here=$(cd "$(dirname "$0")" && pwd)
licenses=$folder/Licenses

faults=0
fault() {
    echo "FAULT: $*" >&2
    faults=$((faults + 1))
}

# --- Libraries ---

check_windows() {
    local file=$1 name
    while IFS= read -r name; do
        [ ! -f "$folder/$name" ] || continue
        case $(tr '[:upper:]' '[:lower:]' <<<"$name") in
        vcruntime* | msvcp* | vcomp* | concrt* | ucrtbased* | api-ms-win-crt-*)
            fault "$(basename "$file") needs $name, which the GPL does not allow in the package"
            ;;
        api-ms-win-* | ext-ms-win-*) ;;
        *) [ -f "$SYSTEMROOT/System32/$name" ] ||
            fault "$(basename "$file") needs $name, which Windows does not have" ;;
        esac
    done < <("$PROGRAMFILES/LLVM/bin/llvm-objdump" -p "$file" | sed -n 's/^ *DLL Name: *//p' | tr -d '\r')
}

# The newest versions that the systems named in the README have.
newest_glibc=2.35
newest_libstdcxx=3.4.30
not_newer() {
    [ "$(printf '%s\n' "$1" "$2" | sort -V | tail -1)" = "$2" ]
}
check_linux() {
    local file=$1 name path
    while IFS= read -r name; do
        case $name in
        ld-linux-x86-64.so.2 | libc.so.6 | libm.so.6 | libdl.so.2 | libpthread.so.0 | librt.so.1 | \
            libgcc_s.so.1 | libstdc++.so.6) ;;
        *) [ -f "$folder/lib/$name" ] ||
            fault "$(basename "$file") needs $name, which is not in the package" ;;
        esac
    done < <(patchelf --print-needed "$file")
    path='$ORIGIN/lib'
    [[ $file != */lib/* ]] || path='$ORIGIN'
    [ "$(patchelf --print-rpath "$file")" = "$path" ] || fault "$(basename "$file") searches elsewhere"
    name=$(objdump -T "$file" | grep -o 'GLIBC_[0-9.]*' | sed 's/.*_//' | sort -V | tail -1)
    not_newer "${name:-0}" $newest_glibc || fault "$(basename "$file") needs glibc $name"
    name=$(objdump -T "$file" | grep -o 'GLIBCXX_[0-9.]*' | sed 's/.*_//' | sort -V | tail -1)
    not_newer "${name:-0}" $newest_libstdcxx || fault "$(basename "$file") needs GLIBCXX $name"
}

if compgen -G "$folder/*.exe" >/dev/null; then
    files=("$folder"/*.exe "$folder"/*.dll) check=check_windows libraries=("$folder"/*.dll)
    [ ${#files[@]} -gt 2 ] || fault "programs or libraries are missing"
else
    files=("$folder/culler-app" "$folder/culler-decoder" "$folder"/lib/*) check=check_linux
    libraries=("$folder"/lib/*)
fi
for file in "${files[@]}"; do
    [ -f "$file" ] && [ ! -L "$file" ] || {
        fault "$file is missing, or a link"
        continue
    }
    $check "$file"
done

# --- Licenses ---

for text in LICENSE LICENSING.md Sources.txt Libraries.txt Crates.txt rust/COPYRIGHT-library.html \
    rust/MIT.txt rust/Apache-2.0.txt; do
    [ -s "$licenses/$text" ] || fault "the licenses have no $text"
done
for library in "${libraries[@]}"; do
    part=$(sed -n "s/^$(basename "$library"): \([^ ]*\) .*/\1/p" "$licenses/Libraries.txt" | head -1)
    [ -n "$part" ] && [ -n "$(ls "$licenses/$part" 2>/dev/null)" ] ||
        fault "there is no license for $(basename "$library")"
done
while IFS= read -r line; do
    fault "$line"
done < <(perl "$here/check-licenses.pl" "$licenses/Libraries.txt" "$licenses/Crates.txt")

if [ $faults -gt 0 ]; then
    echo "$faults faults in $folder" >&2
    exit 1
fi
echo "The package is complete: $(basename "$folder")"

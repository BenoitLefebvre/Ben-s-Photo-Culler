#!/bin/bash
# Names what programs and libraries take from macOS that came after a version of it:
# newer.sh <version> <file>...
#
# A newer function stops the program at its start, or, linked weakly, when it is
# called. On this Mac neither shows. So every name that the files take from macOS
# is given to the compiler, which knows from Apple's headers since when it is there.
#
# This cannot see classes and methods of Objective-C, which Rust looks up by their
# name while it runs: before using a new one, look in Apple's documentation. C++ is
# left out, as its headers refuse anything newer by themselves.
set -euo pipefail

minimum=${1:?usage: newer.sh <version> <file>...}
shift
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sdk=$(xcrun --show-sdk-path)

for framework in AppKit ApplicationServices Carbon CoreFoundation CoreGraphics CoreServices \
    CoreText CoreVideo Foundation ImageIO IOKit Metal MetalKit QuartzCore Security \
    UniformTypeIdentifiers; do
    header=$framework.framework/Headers/$framework.h
    [ ! -f "$sdk/System/Library/Frameworks/$header" ] || echo "#import <$framework/$framework.h>"
done >"$work/headers.h"
for header in CommonCrypto/CommonDigest CommonCrypto/CommonRandom aio arpa/inet copyfile \
    crt_externs dirent dispatch/dispatch dlfcn errno execinfo fcntl fts ifaddrs \
    libkern/OSCacheControl libproc locale mach-o/dyld mach/mach mach/mach_time malloc/malloc \
    math net/if netdb nl_types objc/message objc/runtime os/lock os/log \
    os/os_sync_wait_on_address os/signpost poll pthread pwd sched semaphore setjmp signal \
    spawn stdio stdlib string strings sys/acl sys/attr sys/clonefile sys/event sys/file \
    sys/ioctl sys/mman sys/mount sys/random sys/resource sys/select sys/shm sys/socket \
    sys/stat sys/statvfs sys/sysctl sys/time sys/times sys/ucontext sys/uio sys/un sys/utsname \
    sys/wait sys/xattr sysdir syslog termios time unistd utime util wchar wctype xlocale zlib; do
    [ ! -f "$sdk/usr/include/$header.h" ] || echo "#include <$header.h>"
done >>"$work/headers.h"

# Lines of nm such as "(undefined) weak external _name (from library)".
own=$(for file in "$@"; do basename "$file" | cut -d . -f 1; done)
for file in "$@"; do
    nm -um "$file"
done | sed -n 's/.*(undefined) .*external _\([^ ]*\) (from \(.*\))$/\1 \2/p' | grep -v '^_Z' |
    sort -u | while read -r symbol library; do
    ! grep -qxF -- "${library%%.*}" <<<"$own" || continue
    case $symbol in
    OBJC_CLASS_\$_*) echo "${symbol#*_\$_} [${symbol#*_\$_} class]" ;;
    OBJC_* | _objc_empty_*) ;;
    *) echo "$symbol &$symbol" ;;
    esac
done >"$work/uses"
[ -s "$work/uses" ] || {
    echo "cannot tell what the files take from macOS"
    exit
}

# These are in no header, and in every macOS for this processor.
while read -r symbol; do
    grep -vF -- "$symbol &$symbol" "$work/uses" >"$work/rest" || true
    mv "$work/rest" "$work/uses"
done <<'NAMES'
CGSMainConnectionID
CGSSetWindowBackgroundBlurRadius
_Unwind_Backtrace
_Unwind_DeleteException
_Unwind_GetDataRelBase
_Unwind_GetIP
_Unwind_GetIPInfo
_Unwind_GetLanguageSpecificData
_Unwind_GetRegionStart
_Unwind_GetTextRelBase
_Unwind_RaiseException
_Unwind_Resume
_Unwind_SetGR
_Unwind_SetIP
__chkstk_darwin
__cxa_allocate_exception
__cxa_atexit
__cxa_begin_catch
__cxa_end_catch
__cxa_free_exception
__cxa_guard_abort
__cxa_guard_acquire
__cxa_guard_release
__cxa_pure_virtual
__cxa_rethrow
__cxa_throw
__dynamic_cast
__gxx_personality_v0
__memcpy_chk
__muldc3
__mulsc3
__stack_chk_fail
__stack_chk_guard
objc_alloc
objc_autoreleasePoolPop
objc_autoreleasePoolPush
objc_autoreleaseReturnValue
objc_copyWeak
objc_destroyWeak
objc_initWeak
objc_loadWeakRetained
objc_release
objc_retain
objc_retainAutoreleasedReturnValue
realpath$DARWIN_EXTSN
NAMES

# One line for each name, after the headers.
compile() {
    {
        cat "$work/headers.h"
        awk '{ sub(/^[^ ]* /, ""); print "void use_" NR "(void) { (void)" $0 "; }" }' \
            "$work/uses"
    } >"$work/all.m"
    xcrun clang -fsyntax-only -fno-spell-checking -ferror-limit=0 -Wno-everything \
        -Wunguarded-availability -target "$(uname -m)-apple-macos$minimum" -isysroot "$sdk" \
        "$work/all.m" >"$work/said" 2>&1 || true
}

compile
# It says nothing about age while there are names it does not know.
sed -n "s/.* error: [^']*'\([^']*\)'.*/\1/p" "$work/said" | sort -u >"$work/unknown"
if [ -s "$work/unknown" ]; then
    sed "s/.*/&: no header says since when macOS has it. If it is old enough, add it to newer.sh/" \
        "$work/unknown"
    awk 'NR == FNR { unknown[$1]; next } !($1 in unknown)' "$work/unknown" "$work/uses" >"$work/rest"
    mv "$work/rest" "$work/uses"
    compile
fi
sed -n 's/.* error: //p; s/.* warning: //p' "$work/said"

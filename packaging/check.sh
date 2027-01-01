#!/bin/bash
# Checks a finished app: check.sh <app>
#
# It has to work without the package manager's libraries, be signed after the
# last change, and be able to decode photos. Prints every fault it finds. Opens
# no window.
set -uo pipefail

app=${1:?usage: check.sh <app>}
app=$(cd "$app" && pwd) || exit 1
here=$(cd "$(dirname "$0")" && pwd)
contents=$app/Contents
plist=$contents/Info.plist
decoder=$contents/MacOS/culler-decoder
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT

faults=0
fault() {
    echo "FAULT: $*" >&2
    faults=$((faults + 1))
}

# --- Libraries ---

program_rpath=@executable_path/../Frameworks
check_code() {
    local file=$1 name=${1#"$contents"/} line rpaths
    [ -f "$file" ] && [ ! -L "$file" ] || {
        fault "$name is missing, or a link"
        return
    }
    while IFS= read -r line; do
        case $line in
        /usr/lib/* | /System/*) ;;
        @rpath/*)
            [ -f "$contents/Frameworks/${line#@rpath/}" ] ||
                fault "$name needs ${line#@rpath/}, which is not in the app"
            ;;
        *) fault "$name points outside the app: $line" ;;
        esac
    done < <(otool -L "$file" | sed -n 's/^[[:space:]]\(.*\) (compatibility .*/\1/p')

    rpaths=$(otool -l "$file" | sed -n '/LC_RPATH/,/path /s/^ *path \(.*\) (offset .*/\1/p')
    case $file in
    *.dylib) [ -z "$rpaths" ] || fault "$name has its own search path: $rpaths" ;;
    *) [ "$rpaths" = "$program_rpath" ] ||
        fault "$name should search $program_rpath, but searches: ${rpaths:-nowhere}" ;;
    esac

    ! LC_ALL=C grep -qaF -- "$HOME/" "$file" || fault "$name contains the path of the home folder"

    local needs
    needs=$(vtool -show-build "$file" | awk '$1 == "minos" { print $2 }' | sort -V | tail -1)
    [ -n "$needs" ] || fault "$name does not say which macOS it needs"
    [ "$(printf '%s\n' "$needs" "$minimum" | sort -V | tail -1)" = "$minimum" ] ||
        fault "$name needs macOS $needs, but Info.plist says $minimum"
}

minimum=$(plutil -extract LSMinimumSystemVersion raw "$plist" 2>/dev/null) || minimum=0
check_code "$contents/MacOS/culler-app"
check_code "$decoder"
for library in "$contents"/Frameworks/*; do
    [ -e "$library" ] || {
        fault "there are no libraries in the app"
        break
    }
    check_code "$library"
done
# The number above is only what a file claims.
newer=$("$here/newer.sh" "$minimum" "$contents"/MacOS/* "$contents"/Frameworks/*.dylib) ||
    fault "cannot tell whether the app needs a newer macOS than $minimum"
while IFS= read -r line; do
    [ -z "$line" ] || fault "for macOS $minimum: $line"
done <<<"$newer"

# --- Licenses ---

licenses=$contents/Resources/Licenses
for text in LICENSE LICENSING.md Sources.txt Libraries.txt Crates.txt rust/COPYRIGHT-library.html \
    rust/MIT.txt rust/Apache-2.0.txt; do
    [ -s "$licenses/$text" ] || fault "the licenses have no $text"
done
for library in "$contents"/Frameworks/*.dylib; do
    grep -q "^$(basename "$library"): " "$licenses/Libraries.txt" 2>/dev/null ||
        fault "Libraries.txt does not name $(basename "$library")"
done
# Lines are "name, license, more", in Crates.txt between the heading and the
# first text; any other line there is a fault as well. With a part that is under
# the GPL alone, the app could not be had under any other license. "GPL or
# something else" is fine.
while IFS= read -r line; do
    fault "$line"
done < <(/usr/bin/perl -ne '
    next if $ARGV =~ /Crates\.txt$/ ? $. == 1 || !/\S/ : !/^\S+\.dylib: /;
    last if /^-{80}$/;
    unless (/^\S+(?:: \S+)? [^ ,]+, ([^,]*), \S/) {
        print "cannot read this line about licenses: $_";
        next;
    }
    my $terms = $1;
    my $free = $terms !~ /^\s*$|NOASSERTION|NONE/;
    if ($terms =~ /\bA?GPL/) {
        # Brackets would need more than this.
        $free &&= $terms !~ /[()]/ && grep { !/\bA?GPL/ } split m{ OR |/}, $terms;
    }
    print "under the GPL alone, or under no known license: $_" unless $free;
} continue {
    close ARGV if eof;
' "$licenses"/Libraries.txt "$licenses"/Crates.txt)

# --- Signature and description ---

codesign --verify --deep --strict "$app" 2>"$work/codesign" ||
    fault "the signature is not valid: $(tr '\n' ' ' <"$work/codesign")"
# Users may put in another build of a library, which these would refuse.
for file in "$contents"/MacOS/*; do
    ! codesign -dv "$file" 2>&1 | grep -qE '^CodeDirectory .*flags=[^ ]*(runtime|library-validation)' ||
        codesign -d --entitlements - --xml "$file" 2>/dev/null |
        grep -q 'com.apple.security.cs.disable-library-validation</key><true/>' ||
        fault "the signature of $(basename "$file") allows no other libraries"
done
plutil -lint -s "$plist" >&2 || fault "Info.plist is not valid"
value() {
    plutil -extract "$1" raw -o - "$plist" 2>/dev/null
}
program=$(value CFBundleExecutable)
[ -n "$program" ] && [ -f "$contents/MacOS/$program" ] && [ -x "$contents/MacOS/$program" ] ||
    fault "Info.plist names a program that is not there: ${program:-none}"
icon=$(value CFBundleIconFile)
icon=$contents/Resources/${icon%.icns}.icns
[ -f "$icon" ] || fault "Info.plist names an icon that is not there: $(value CFBundleIconFile)"
signed=$(codesign -dv "$app" 2>&1 | sed -n 's/^Identifier=//p')
[ -n "$signed" ] && [ "$(value CFBundleIdentifier)" = "$signed" ] ||
    fault "Info.plist has the identifier $(value CFBundleIdentifier), but the signature ${signed:-none}"
for place in DesktopFolder DocumentsFolder DownloadsFolder NetworkVolumes RemovableVolumes; do
    [ -n "$(value "NS${place}UsageDescription")" ] ||
        fault "Info.plist does not say why the app needs access: NS${place}UsageDescription"
done
[ "$(value LSEnvironment.LIBHEIF_PLUGIN_PATH)" = /var/empty ] ||
    fault "Info.plist does not keep libheif from loading plug-ins from elsewhere"
if grep -rnE '/(Users|home)/[A-Za-z0-9]' "$plist" "$here"/* >&2; then
    fault "a path of a home folder is in the files above"
fi

# --- Icon ---

if iconutil -c iconset -o "$work/icon.iconset" "$icon" 2>/dev/null; then
    for image in 16x16@2x:32 32x32@2x:64 128x128:128 128x128@2x:256 256x256:256 256x256@2x:512 \
        512x512:512 512x512@2x:1024; do
        pixels=${image#*:}
        image=${image%:*}
        width=$(sips -g pixelWidth "$work/icon.iconset/icon_$image.png" 2>/dev/null |
            awk '/pixelWidth/ { print $2 }')
        [ "$width" = "$pixels" ] || fault "the icon has no image $image of $pixels pixels"
    done
    for image in 16x16 32x32; do
        [ ! -e "$work/icon.iconset/icon_$image.png" ] ||
            fault "the icon has an image $image, which macOS would put on a gray plate"
    done
else
    fault "there is no usable icon"
fi

# --- Decoding, with the package manager's folders out of reach ---

brew=$(brew --prefix 2>/dev/null) || brew=/opt/homebrew
profile='(version 1)(allow default)(deny file-read* (subpath (param "BREW"))
    (subpath "/opt/homebrew") (subpath "/usr/local") (subpath "/opt/local"))'
if [ -d "$brew" ] && sandbox-exec -D BREW="$brew" -p "$profile" /bin/ls "$brew" >/dev/null 2>&1; then
    fault "the sandbox does not keep the decoder from $brew"
fi

# Left half red, right half blue.
/usr/bin/perl -e '
    my ($w, $h) = (320, 240);
    my $row = "\x00\x00\xff" x ($w / 2) . "\xff\x00\x00" x ($w / 2);
    binmode STDOUT;
    print "BM", pack("VVVVVVvvVVVVVV", 54 + $w * $h * 3, 0, 54, 40, $w, $h, 1, 24, (0) x 6), $row x $h;
' >"$work/photo.bmp"
for format in jpeg heic avif; do
    sips -s format $format "$work/photo.bmp" --out "$work/photo.$format" >/dev/null 2>&1 &&
        [ -s "$work/photo.$format" ] || fault "macOS made no $format file to test with"
done
# Starts like a CR3 file, and goes on with nonsense.
/usr/bin/perl -e '
    binmode STDOUT;
    print pack("N", 24), "ftypcrx ", pack("N", 1), "crx isom", "nonsense" x 5000;
' >"$work/damaged.cr3"

# Speaks the protocol of crates/culler-image/src/protocol.rs.
/usr/bin/perl - "$work" sandbox-exec -D BREW="$brew" -p "$profile" "$decoder" <<'PERL' ||
use strict;
use warnings;
use IPC::Open2;

my ($work, @command) = @ARGV;
my $faults = 0;
sub fault { print STDERR "FAULT: @_\n"; $faults++ }

$SIG{ALRM} = sub { fault("the decoder does not answer"); exit 1 };
$SIG{PIPE} = "IGNORE";
alarm 60;
my $pid = open2(my $from, my $to, @command);
# However this script ends, the decoder does too.
END {
    local $?;
    if ($pid) {
        kill "KILL", $pid;
        waitpid $pid, 0;
    }
}
binmode $_ for $from, $to;

sub get {
    my $want = shift;
    my $bytes = "";
    while (length $bytes < $want) {
        read($from, $bytes, $want - length $bytes, length $bytes)
            or do { fault("the decoder ended"); exit 1 };
    }
    return $bytes;
}

my $id = 0;
# Asks for a whole image. Gives the kind of the reply and its content.
sub ask {
    my ($code, $path) = @_;
    my $body = pack("Q<CVC", ++$id, $code, 0, 0);
    # The most bytes that decoding may take.
    $body .= pack("Q<", 1 << 30) if $code == 1;
    $body .= $path;
    print $to pack("V", length $body), $body;
    $to->flush;
    my $reply = get(unpack "V", get(4));
    my ($answered, $kind) = unpack "VxxxxC", $reply;
    fault("the decoder answered something else") if $answered != $id;
    return ($kind, substr $reply, 9);
}

for my $format ("jpeg", "heic", "avif") {
    my ($kind, $reply) = ask(1, "$work/photo.$format");
    if ($kind != 0) {
        fault("the decoder cannot read a $format file: " . ($reply =~ s/[^ -~]//gr));
        next;
    }
    my ($width, $height) = unpack "VV", $reply;
    my $pixels = get($width * $height * 3);
    my $at = sub { unpack "CCC", substr $pixels, 3 * ($width * int($height / 2) + shift), 3 };
    my @left = $at->(int $width / 4);
    my @right = $at->(int $width * 3 / 4);
    fault("the decoder reads a $format file wrongly: ${width}x$height, @left, @right")
        unless "$width $height" eq "320 240"
            && $left[0] > 200 && $left[2] < 80 && $right[2] > 200 && $right[0] < 80;
}
my ($kind, $reply) = ask(1, "$work/damaged.cr3");
fault("the decoder does not refuse a damaged CR3 file") if $kind != 2;
($kind) = ask(3, "");
fault("the decoder does not go on after a damaged file") if $kind != 3;
close $to;
waitpid $pid, 0;
$pid = 0;
exit($faults ? 1 : 0);
PERL
    fault "decoding failed without the package manager's folders"

if [ $faults -gt 0 ]; then
    echo "$faults faults in $app" >&2
    exit 1
fi
echo "The app is complete: $app"

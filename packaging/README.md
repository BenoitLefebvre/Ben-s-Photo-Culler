# Packages

`bundle.sh` makes the app for macOS, as told here first. Windows and Linux have a
part of their own at the end.

## macOS

This makes "Ben's Photo Culler.app" for Macs with the same processor as the one it
is built on, and macOS 14 or later. So far it was tried on macOS 27 only.

1. Install what the build needs: Rust, Apple's command line tools, and
   `brew install cmake librsvg pkgconf python`. On a
   Mac with an Intel processor also `nasm`.
2. Choose a certificate to sign with, if you have one.
   `security find-identity -v -p codesigning` lists them. Take the long number
   in front of the name:

   ```sh
   export CULLER_SIGN_IDENTITY=<the long number>
   ```

   Without a certificate the app works too, but after each new build macOS asks
   again for access to drives and folders.
3. Run `packaging/bundle.sh`. It builds the app into `target/bundle/` and checks
   it with `packaging/check.sh`. The first time, it also fetches and builds the
   libraries, about 200 MB of source.
4. Quit the app if it is open, and drag the new one into Applications.

macOS asks once for access when you open a folder on an external drive, on a
network drive, or in Desktop, Documents or Downloads. If you said no, change it
in System Settings, Privacy & Security, Files and Folders.

## The icon in the window

The bar at the top of the window shows `crates/culler-app/assets/icon-128.png`,
which is built into the app. It is the round `icon.svg` without its empty edge.
After a change to `icon.svg`, make it again:

```sh
sed 's/viewBox="0 0 200 200"/viewBox="19 19 162 162"/' icon.svg |
    rsvg-convert -w 128 -h 128 -o crates/culler-app/assets/icon-128.png
```

## The libraries

`libraries.sh` builds LibRaw, libheif and what they need from source, for macOS 14:
Homebrew's only run on the macOS they were made for, or later. It takes fixed
versions from the official addresses and checks the SHA-256 of each. The result
stays in `target/libraries/` and is built again only when the script, the compiler
or cmake changes. For a newer version, change the number and the SHA-256.

- **libheif without x265:** Homebrew's libheif can also write HEIC files. For that
  it brings along x265, which is under the GPL alone, so that no one could get the
  app under another license. The app only reads these files, so this libheif can
  only read: HEIC with libde265, and AVIF with dav1d.
- **LibRaw** is built with `-O2`. With `-O3` it takes much longer to unpack CR3
  files. Without lcms2, which Homebrew's has, the pictures are the same.

Development and the tests use Homebrew's libraries. Its libheif reads AVIF with
libaom.

## The oldest macOS

`minimum` in `bundle.sh` is the version that the app is built for. `check.sh` finds
out whether anything in the app needs a newer one:

- Each program and library says itself which macOS it was built for.
- `newer.sh` gives every function that they take from macOS to the compiler, which
  knows from Apple's headers when it came.
- The C and C++ libraries do not build if they use anything newer without a check.

None of them sees classes and methods of AppKit, Foundation and Metal, which Rust
looks up by their name while the app runs. Before using a new one, look up since
when it is there, and ask `respondsToSelector` if that is after macOS 14.

## Licenses

`Contents/Resources/Licenses` in the app holds:

- `LICENSE` and `LICENSING.md`, the terms of the app.
- `Sources.txt`, where the source of the app and of the libraries is, and how to
  put in another build of a library. It is made from `sources.txt`.
- `Libraries.txt`, the libraries in `Contents/Frameworks` with their version,
  license and source, and a folder with the texts for each.
- `Crates.txt`, the Rust packages in the programs, with all texts, those of the
  fonts too.
- `rust`, the same for Rust's own library.

`bundle.sh` stops if a library or package is under the GPL alone, if it does not
say what it is under, or if it has no text. Some Rust packages have their texts
only in their repository. `crate-licenses.txt` lists those with the reason, and
the script fetches the texts once, and checks their SHA-256 each time.

## Using another build of a library

libheif, libde265 and LibRaw are under the LGPL: whoever has the app may put in
their own version of them. They are separate files in `Contents/Frameworks`, and
the signature of the app does not tie it to the ones it came with. The new one
needs the same file name and has to fit the old one. For libde265, in a copy of
the app:

```sh
app="Ben's Photo Culler.app"
library="$app/Contents/Frameworks/libde265.0.dylib"
cp path/to/your/libde265.0.dylib "$library"
install_name_tool -id @rpath/libde265.0.dylib "$library"
codesign --force --sign - "$library"
codesign --force --sign - "$app"
packaging/check.sh "$app"
```

If the new one needs other libraries outside of macOS, which `otool -L` shows,
put them there as well, and point to each with
`install_name_tool -change <old path> @rpath/<file name>` before signing. If
`check.sh` says that the library has its own search path, take that out with
`install_name_tool -delete_rpath <path>`, also before signing. macOS then asks
again for access to drives and folders, since the signature is another.

If the app is ever signed with `--options runtime`, as notarizing demands, it
needs the entitlement `com.apple.security.cs.disable-library-validation`.
Otherwise macOS would refuse other builds of the libraries. `check.sh` looks for
that.

## Passing it on

The app may be passed on under the terms in `LICENSE`, which ask for the source
code of that version along with it. The sources of the libraries are named in
`Libraries.txt`.

It is not notarized, so other Macs refuse it until their user allows it in
System Settings, Privacy & Security.

## Windows and Linux

GitHub builds these: `.github/workflows/build.yml` runs on branches named
`lane-port-*`, or when started by hand, and keeps the package for Linux for 3 days
with the run. The one for Windows is built, checked and started there, but not kept
until the file work is proven on Windows. Nothing is signed.

- `native.sh` builds the C libraries from their official sources, each in a fixed
  version and with its SHA-256 checked. libheif is as small as in the app for macOS.
  For a newer version, change the number and the SHA-256 there.
- `package.sh` builds the programs and puts them into `target/package/` with the
  libraries and licenses: a `.zip` for Windows, a `.tar.gz` for Linux.
- `check-package.sh` stops it if a program needs something that is neither in the
  package nor part of the system, if a license is missing, or if the package would
  need a newer Linux than the README says.

The workflow then unpacks the result elsewhere, decodes a made-up JPEG, HEIC, AVIF
and DNG with its helper, and opens the app with them. The picture of the window is
beside the package.

Then it fetches five public RAW files, from Canon, Fujifilm, Nikon, Sony and Leica,
and compares what becomes of them with what a Mac makes of them. All are CC0;
`crates/culler-develop/tests/public_raws/files.txt` has their addresses. GitHub keeps
them, so that the site is asked rarely. To do the same elsewhere:

```
packaging/public-raws.sh path/to/folder
CULLER_PUBLIC_RAWS=path/to/folder cargo test -p culler-develop --test public_raws -- --ignored --nocapture
```

Linux programs need the glibc of the system they were built on, or a later one, so
they are built on the oldest one that GitHub has. On Windows, the runtime of
Microsoft's compiler is inside the programs and libraries: the GPL does not let a
package bring it as DLLs. For the same reason LibRaw uses LLVM's OpenMP library there,
`libomp.dll`, and not Microsoft's.

The OpenMP library is the one part that is not built here from a fixed source. It
comes ready with the compiler of the build computer: on Windows from the LLVM that
GitHub has installed there, on Linux from Ubuntu's package, which Ubuntu builds with
its own changes. The build log prints its version and SHA-256, and `Libraries.txt`
in the package says the same and where it is from. The text of its license is that
of LLVM 20.1.8, whatever the version.

To put in another build of a library, see `Licenses/Sources.txt` in the package.

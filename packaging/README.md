# Install

This makes "Ben's Photo Culler.app" for the Mac it is built on.

1. Install what the build needs: Rust, Apple's command line tools, and
   `brew install libraw libheif librsvg pkgconf`.
2. Choose a certificate to sign with, if you have one.
   `security find-identity -v -p codesigning` lists them. Take the long number
   in front of the name:

   ```sh
   export CULLER_SIGN_IDENTITY=<the long number>
   ```

   Without a certificate the app works too, but after each new build macOS asks
   again for access to drives and folders.
3. Run `packaging/bundle.sh`. It builds the app into `target/bundle/` and checks
   it with `packaging/check.sh`.
4. Quit the app if it is open, and drag the new one into Applications.

macOS asks once for access when you open a folder on an external drive, on a
network drive, or in Desktop, Documents or Downloads. If you said no, change it
in System Settings, Privacy & Security, Files and Folders.

The app needs the macOS version that its libraries were built for, which is
usually the one of this Mac. After an update of the libraries, build again: the
app has its own copies.

## The icon in the window

The bar at the top of the window shows `crates/culler-app/assets/icon-128.png`,
which is built into the app. It is the round `icon.svg` without its empty edge.
After a change to `icon.svg`, make it again:

```sh
sed 's/viewBox="0 0 200 200"/viewBox="19 19 162 162"/' icon.svg |
    rsvg-convert -w 128 -h 128 -o crates/culler-app/assets/icon-128.png
```

## Not for passing on

The app is for your own Mac. It is not notarized, so other Macs would refuse it.
It also contains x265, which libheif brings along and which is under the GPL:
passing the app on would need a build without it, or the terms of the GPL for
the whole app. The licenses of the bundled dynamic libraries are in
`Contents/Resources/Licenses`.

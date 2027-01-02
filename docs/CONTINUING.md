# Continuing the work

State on 1 January 2027: version 1.0.24 is released for macOS, Windows and Linux.
Nothing is half done. This page says where things are, how to make the next
version, and what is still open.

## Where things are

| What | Where |
|---|---|
| What the app should do, and why | `docs/superpowers/specs/` |
| How it was built, task by task | `docs/superpowers/plans/` |
| Ratings and labels in `.xmp` files | `crates/culler-xmp` |
| Reading photos, in a helper program of its own | `crates/culler-image` |
| Developing RAW files | `crates/culler-develop` |
| Lists, filters, names, undo | `crates/culler-core` |
| Window, work on files, each system (`src/platform`) | `crates/culler-app` |
| Building the downloads | `packaging/README.md` |
| Web page, served by GitHub Pages from `docs/` on `main` | `docs/index.html` |

Rules that every change has to keep: originals are never modified, no file is
overwritten, and no rating is lost, changed silently or given to another photo.

## Making the next version

1. Work on a branch. One named `lane-port-…` is built and tested for Windows and
   Linux on GitHub when it is pushed (`.github/workflows/build.yml`).
2. Raise `version` in `Cargo.toml`. Versions are 1.0.N.
3. Run `cargo test --workspace --locked` on a Mac and the workflow for the other two,
   on the same commit. A test that fails only now and then gets its cause found; so
   far most of those had looked before a thread was done.
4. Take the packages for Windows and Linux from the run, and make the one for the Mac
   with `packaging/bundle.sh`. Look at the pictures of the started apps in the run.
5. Change the version and the three links in `README.md` and `docs/index.html`.
6. Push the tag, make the release as a draft with the three files, download them again
   and compare the checksums, then publish it as the latest.
7. Push `main` only after that, since its links lead to the new files.

The app asks GitHub for the latest release, so the tag has to be `vX.Y.Z`, and the
repository must keep its name or a redirect from it.

## Open

First for the next version:

- **A rating beside the wrong photo.** If another program gives photo B the former
  name of photo A within the milliseconds in which A's rating is saved, the rating can
  land beside B. `library/ratings.rs` finds the photo of a save by the path of the
  sidecar alone; it should also know which save it was.

Smaller:

- Work on files waits while the list of a network folder hangs (`watch.rs`).
- One thread writes all sidecars, so a drive that hangs holds up the others.
- The commands for tests are compiled into the released helper (`helper.rs`), off
  unless an environment variable is set.
- On Windows, the folders above the open one cannot be renamed by other programs.
  Looking every two seconds instead of watching would end that.
- On Windows, Undo is offered after the Recycle Bin, but cannot bring photos back.
- Some DNG files show their edits twice; the monochrome picture style is in color at
  100 %.

To be tried by a person:

- Windows and Linux: everything. Only the automatic tests have used them.
- The first start of the download on a Mac, also one with macOS 14, 15 or 26.
- Real drives: one unplugged during a move or a save, moves between two drives, memory
  cards, network drives, the Trash of an external drive (Plan 3, Task 14).
- HEIC from an iPhone, and RAW files of cameras that are not in the tests.
- The focus point on vertical Canon photos.

Waiting for material:

- Exact strengths of the sliders, from single-slider exports out of Lightroom
  (Plan 2, Task 9, has the list). Until then edits are shown approximately.
- The temperature that is shown for Fujifilm photos "as shot" is about 6 % low.

Only if wanted: a paid Apple membership to have the app checked ("notarized"), a
signature for Windows, and the map view that was left out.

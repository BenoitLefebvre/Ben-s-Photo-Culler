# Ben's Photo Culler

A Mac app for choosing the best photos of a shoot. Open a folder, look through
the photos, and give them stars, color labels or a reject mark from the
keyboard. There is nothing to import first.

- It shows RAW files from most cameras, and JPEG, HEIC, AVIF, PNG, TIFF, WebP,
  GIF, BMP and Photoshop files.
- Ratings and labels are saved in small `.xmp` files beside the photos, called
  sidecars. Lightroom Classic, Camera Raw and Bridge use the same kind of file.
- Photos with edits from Lightroom or Camera Raw appear cropped, rotated and
  roughly as edited.

The app is still being built. This page describes what works now.

## Build and run

There is no ready-made app to download yet, so it has to be built once. You
need a Mac with Apple silicon and [Homebrew](https://brew.sh).

1. Open Terminal and install what the app is built with. Rust has to be version
   1.100 or later.

   ```
   xcode-select --install
   brew install rust libraw libheif pkgconf
   ```

2. In the folder of this project, build the app. The first time takes several
   minutes.

   ```
   cargo build --release
   ```

3. Start it:

   ```
   target/release/culler-app
   ```

Build with the command above rather than `cargo run`, which leaves out
`culler-decoder`, the helper program that opens the photos. The two have to stay
in the same folder.

If a folder cannot be read, macOS may be blocking access. You can allow it in
System Settings > Privacy & Security > Files and Folders.

**Run only one copy at a time.** Two copies overwrite each other's settings,
favorites included.

## Finding your way

- **Black bar:** drag it to move the window, or double-click it for what System
  Settings say, as with the title bar of any other app. At the right are the list
  of shortcuts and the version of the app. When it opens, the app asks GitHub
  whether there is a newer version, and then shows a button that opens its page
  in the browser. Click the version to turn that off, or to check now. The app
  uses the internet for nothing else.
- **Left:** folders, in three tabs. Favorites are folders you choose yourself,
  Places are your home and Pictures folders, and Volumes are your drives. Click
  the star on a folder to make it a favorite. Below the folders is
  "More filters", with groups to filter by, such as camera, lens, file type,
  edits and keywords. A click on the title of a group folds it, and
  the three dots beside it move, change or remove it. "+" adds a group, and the
  pin keeps the filter when you open another folder. Drag the line above the
  section to give it more or less room, or all the way down to leave only its
  title; a click on the title does the same, and opens it again. A double click
  on the line makes both parts equal. "Sharpness" is folded at first, because the
  app measures every photo in the folder while it is open.
- **Above the photos:** the path of the open folder. Click a part of it to go
  there. The round arrow at the right end reads the folder again. That finds what
  other apps or computers have changed if the app has not noticed, as on network
  drives.
- **Middle:** the folders inside the open one, then its photos. "Include
  subfolders", on the left, shows the photos of all folders inside as well.
- **Top:** which photos to show, by stars, label or rejects, and in what order. Below each star and label is how many photos have it. In a
  narrow window, large numbers are short, such as 12k; point at one for the
  exact number. "Clear" appears while anything is checked, here or in "More
  filters", and says how many are checked there.
- **Beside the search button:** three buttons for how photos are shown. The small
  frame marks in green where the camera focused, on the thumbnails and on large
  photos. This works for Canon EOS and Fujifilm cameras. The next one colors what
  is pure white or pure black, and the last one shows the photos without their
  edits. In a narrow window these two are in the small menu beside the first.
  Only the edits are always back when the app is opened again.
- **On the large photo:** "5 of 29" with the icon of a stack is its place in its
  burst. "Counters", above the photo and in its right-click menu, turns this off
  or on, and also "47 of 253", its place among all photos shown.
- **Bottom:** the size of the thumbnails; two views, "Gallery" and "Filmstrip",
  which shows the highlighted photo large above one row of thumbnails, with every
  photo of a stack in it; "Thumbnails only", which leaves out the
  names and the buttons and shows the stars and labels on the pictures; and
  "Auto-advance", which goes on to the next photo after you rate one. In a narrow
  window, these are icons; point at one to see what it does.

## Keys

| Key | What it does |
|---|---|
| `1` to `5` | Give that many stars |
| `0` | Remove the stars or the rejection |
| `X` | Reject, or take the rejection back |
| `6` to `9` | Red, yellow, green or blue label. Again removes it |
| Cmd + Z | Undo the last rating, label, rejection or work on files |
| Shift + Cmd + Z | Redo it |
| Arrows | Go to another photo or folder |
| Shift + arrows | Select several photos |
| Cmd + A | Select all photos shown |
| Cmd + D | Unselect all photos |
| `N` | Go to the next photo that is not reviewed |
| `G` | Open or close a stack |
| Shift + X | Keep what is selected in a stack, and reject the rest of it |
| Enter | Open the folder that has the focus |
| Cmd + Up | Go to the folder above |
| Cmd + R | Read the open folder again |
| Cmd + F | Find photos by name |
| Shift + Cmd + R | Rename the selected photos |
| Shift + Cmd + C | Copy the names of the selected photos |
| Cmd + Backspace | Move the selected photos to the Trash |
| Space | Show the photo large, and go back |
| `F` | Show the photo in full screen |
| `C` | Compare 2 to 4 selected photos, and go back |
| `Z` | Zoom in or out |
| `A` | Mark where the camera focused, or stop marking it |
| Shift + A | Zoom to where the camera focused |
| `W` | Mark what is pure white or pure black, or stop marking it |
| `O` | Switch between the edited look and the camera's original |
| `P` | Hide both side panels, or bring them back |
| Cmd + `+` `-` `0` | Make everything in the window larger or smaller, or its normal size again |
| Esc | Go back |
| `?` | Show or close the list of shortcuts |
| Cmd + click | Add a photo to the selection, or take it out |
| Shift + click | Select everything up to that photo |
| Double-click | Show a photo large, or open a folder |
| Right-click | Open the menu of a photo or folder |
| Click | In the large photo: zoom in there, or out |
| Wheel | In the large photo: zoom in steps |
| Drag | Move the zoomed photo |
| Drag in preview | Move the zoomed area |

Among the thumbnails, a rating applies to all selected photos. In the large view
it applies to the photo you see.

## What it writes, and what it never touches

**It never changes what is in a photo.** It moves, copies or renames photos, puts
them in the Trash or makes a folder only when you ask for it. Other than that, it
writes only:

- **Sidecars.** `IMG_0001.xmp` belongs to `IMG_0001.CR3`. Only the rating, the
  label and the date of that change are written; everything else in the file,
  such as Lightroom's edits, stays as it was. While saving, there is a hidden
  temporary file beside it for a moment.
- **Its settings,** in `Library/Application Support/BenPhotoCuller` in your home
  folder.
- **A note in the same place,** if some ratings could not be saved when the app
  closed. The next start shows it.
- **A note about work on files,** also there, while photos are moved, copied,
  renamed or put in the Trash. If that is cut off, the next start offers to put it
  right.

Thumbnails are kept in memory only, so they are made again after each start.

A RAW file and a JPEG or HEIC with the same name are shown as one photo and
rated together. If a sidecar is damaged, the app leaves it alone, puts a warning
on the photo and does not save ratings for it. If a rating cannot be saved, for
example on a read-only drive, a message says so and the old rating comes back.

## The "Edited" badge

A small mark beside a photo's name means that it has edits from Lightroom or
Camera Raw. Point at the mark to read which kind:

- **Edited (approx.)** The app imitates the edits on the preview, but not
  exactly. Some, such as texture, clarity, grain and noise reduction, are left
  out. Judge the photo by it, not the final colors.
- **Edited (partial)** Something important is not shown, such as masks, healing
  or a creative look.

A photo that is only cropped, rotated or corrected for its lens has no mark.
Lens corrections are not shown.

## Using the ratings in Adobe apps

- **Photos already in a Lightroom Classic catalog:** Lightroom does not take in
  new ratings by itself. Select the photos there and choose Metadata > Read
  Metadata from File. This replaces what the catalog says about them, edits
  included, with what is in the files. So *before* rating in this app, select
  the photos in Lightroom and choose Metadata > Save Metadata to File.
- **JPEG, DNG, TIFF and Photoshop files on their own:** Adobe apps normally keep
  the ratings of these inside the photo itself, which this app never changes. So
  its ratings for them may not reach Adobe apps. RAW files such as CR3, NEF, ARW
  and RAF use sidecars.
- **Rejected photos:** they are marked the way Bridge does it. Lightroom keeps
  its own reject flags in its catalog, so rejections may not carry over. If you
  need them there, use a label or a star rating instead.
- **Photoshop files:** save them with "Maximize Compatibility" on. Without it,
  the file has no finished picture for other apps to show, and may look blank.

Try this with a few photos before you rely on it for a whole shoot.

## Measuring the speed

`culler-bench` shows how fast the app is with one of your folders. It takes a
minute at most and only reads the folder. Quit the app first, so that the two do
not slow each other down.

```
target/release/culler-bench path/to/folder
```

Add `--json` for output that another program can read. It names neither the
folder nor any photo.

## For developers

`cargo test --workspace` runs the tests. The design is in
[docs/superpowers/specs](docs/superpowers/specs).

## License

Ben's Photo Culler is free software under version 3 of the
[GNU General Public License](LICENSE). [LICENSING.md](LICENSING.md) says in short
what that means, and how to get other terms.

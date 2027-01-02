<div align="center">

<img src="crates/culler-app/assets/icon-128.png" width="96" alt="">

# Ben's Photo Culler

A free app for choosing the best photos of a shoot.

<a href="https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/download/v1.0.24/Bens-Photo-Culler-1.0.24-macOS-arm64.zip"><img src="docs/images/download-mac.svg" height="48" alt="Download for Mac"></a>
<a href="https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/download/v1.0.24/Bens-Photo-Culler-1.0.24-windows-x86_64.zip"><img src="docs/images/download-windows.svg" height="48" alt="Download for Windows"></a>
<a href="https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/download/v1.0.24/Bens-Photo-Culler-1.0.24-linux-x86_64.tar.gz"><img src="docs/images/download-linux.svg" height="48" alt="Download for Linux"></a>

Version 1.0.24, free. For Macs with Apple silicon, Windows 10 or later, and Linux (64-bit).
The versions for Windows and Linux are new.

How to open it the first time: [Mac](#mac), [Windows and Linux](#windows-and-linux) · [All versions](https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases) · [First steps](#first-steps)

<img src="docs/images/screenshot.jpg" alt="The app with a folder of photos: folders and filters at the left, thumbnails with stars and labels in the middle, details of the photo at the right">

</div>

Open a folder, look through the photos, and give them stars, color labels or a
reject mark from the keyboard. There is nothing to import first.

- It shows RAW files from most cameras, and JPEG, HEIC, AVIF, PNG, TIFF, WebP,
  GIF, BMP and Photoshop files.
- Ratings and labels are saved in small `.xmp` files beside the photos, called
  sidecars. Lightroom Classic, Camera Raw and Bridge use the same kind of file.
- Photos with edits from Lightroom or Camera Raw appear cropped, rotated and
  roughly as edited.
- It groups bursts, compares up to four photos side by side, marks where the
  camera focused, and filters by camera, lens, exposure, sharpness and more.
- It renames, moves and copies photos together with their sidecars.

## Download

The newest version is on the
[releases page](https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases).

### Mac

You need a Mac with Apple silicon (M1 or later). The app should run on macOS 14 or
later; it was tried on macOS 27 only.

1. Download the file with `macOS` in its name, and open it if it does not unpack
   by itself.
2. Drag "Ben's Photo Culler" into your Applications folder.
3. Open it. macOS says that it cannot check the app, and does not open it. That
   is because Apple has not checked this app: it is not "notarized". Close the
   message.
4. Choose the Apple menu > System Settings > Privacy & Security, scroll down to
   Security, and click "Open Anyway". The button is there for about an hour after
   you tried to open the app. Confirm with your password.

**Or with one command:** instead of steps 3 and 4, open the Terminal app, paste this
line, and press Return. It takes away the mark that macOS puts on downloads
("quarantine"), and the app then opens like any other.

```sh
xattr -dr com.apple.quarantine "/Applications/Ben's Photo Culler.app"
```

Either way is needed once for each version. Do it only if you have the app from the
releases page above, because macOS then no longer warns you about it. Apple explains the first way in
[Open an app by overriding security settings](https://support.apple.com/guide/mac-help/mh40617/mac).

macOS asks for access when you first open a folder on an external or network
drive, or in Desktop, Documents or Downloads. After an update of the app it asks
again, because it takes the new version for another app. If you said no, or a
folder cannot be read, change it in System Settings > Privacy & Security > Files
and Folders.

### Windows and Linux

These versions are new, and nobody has used them for a shoot yet. They are not
signed, so the system cannot tell who made them. Get them only from the releases
page above.

- **Windows 10 or later, 64-bit:** download the file with `windows` in its name and
  unpack all of it into a folder of its own. Open "Ben's Photo Culler" there. If
  "Windows protected your PC" appears, choose "More info", then "Run anyway".
- **Linux, 64-bit (x86_64):** download the file with `linux` in its name, unpack it
  and start `culler-app`. `add-to-menu.sh` beside it adds the app to the menu. Your
  system has to be at least as new as Ubuntu 22.04, Debian 12 or Fedora 36. Choosing
  folders needs the desktop portal, which GNOME and KDE have.

Leave the files of the folder together: the app needs them.

This page describes the Mac version. What is different on Windows and Linux:

- Ctrl takes the place of Cmd, and Alt that of Option. Windows has the Recycle Bin
  for the Trash.
- On FAT and exFAT drives, such as most memory cards, the app does not move, rename
  or trash photos, or copy any to them, because files cannot be told apart safely
  there. Ratings work. The same goes for ReFS drives on Windows, and on Linux for
  drives that a helper program attaches (FUSE), as some systems do for exFAT and
  NTFS.
- On Windows, Ctrl + Z does not bring photos back from the Recycle Bin. Restore them
  in File Explorer. If Windows deletes a file for good instead of recycling it, the
  app says so and stops the work.
- On Windows, while a folder is open in the app, other programs such as File
  Explorer cannot rename or move the folders above it. Open another folder in the
  app first, or close the app.
- On Windows, a photo that is marked as read-only is moved, renamed and sent to the
  Recycle Bin like any other, as File Explorer does it. The question before the
  Recycle Bin says how many such photos there are.
- Photos cannot be dragged into other apps. On Linux, a folder can be dragged in
  from the file manager only in an X11 session, not under Wayland; use the list of
  folders or "Places" there.
- When ratings could be neither saved nor noted as the app closes, the Mac asks
  what to do. Windows asks only when the window is closed, not at a logout. Linux
  asks if zenity or kdialog is installed, and otherwise says nothing more at the
  end; each rating that was refused has been told when it happened.
- Colors are made for an ordinary (sRGB) display. On a display with more colors,
  photos may look too strong.
- The settings are in `%APPDATA%\BenPhotoCuller` on Windows and in
  `~/.config/BenPhotoCuller` on Linux.

## First steps

1. Click a folder at the left, or drag one from the Finder onto "Favorites".
2. Go through the photos with the arrow keys. Space shows one large.
3. Press `1` to `5` for stars, `X` to reject, and Cmd + Z to take it back. `?`
   shows all keys.

Try it with a copy of a few photos before you rely on it for a whole shoot.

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
  there. The round arrow before the path reads the folder again. That finds what
  other apps or computers have changed if the app has not noticed, as on network
  drives.
- **Middle:** the folders inside the open one, then its photos. "Include
  subfolders", on the left, shows the photos of all folders inside as well.
- **Top:** which photos to show, by stars, label or rejects, and in what order.
  Below each star and label is how many photos have it. In a narrow window, large
  numbers are short, such as 12k; point at one for the exact number.
  "Clear" appears while anything is checked, here or in "More filters", and says
  how many are checked there.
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

## Working with files

Right-click a photo, or the selected ones, to rename, move, copy or trash them,
or to open them in another app. You can also drag photos onto a folder: that moves
them within a drive and copies them to another one. Hold Option to copy or Cmd to
move in any case.

- **What goes along:** the sidecar, the JPEG or HEIC that is shown as one photo
  with a RAW, and files of the same name that belong to the photo: `.acr`
  from Camera Raw, `.thm`, `.wav`, `.aae`, `.dop` and `.pp3`. The video of a Live
  Photo stays behind: move its `.MOV` file yourself. If two photos have the same
  name but for the file type, files such as `.acr` stay behind as well.
  After a move, the app says how many files it left and names one.
- **Nothing is overwritten.** If a name is taken, you can skip those photos or
  give them a number. When you rename, the window shows all new names first.
- **Moving to another drive** copies each photo, reads the copy back and compares
  it, and only then removes the original. That one does not go to the Trash.
  Dates and Finder tags are kept as far as the other drive can store them; access
  rights set for single users (access control lists) are not.
- **The Trash:** photos go to the Trash of their drive, after a question. There is
  no way to delete for good. On a drive without a Trash, such as many network
  drives, the app refuses. Use Cmd + Z in the app to bring photos back, rather
  than "Put Back" in the Finder, which may not know where they were.
- **Undo:** Cmd + Z takes back moving, copying, renaming and the Trash, as long as
  the files have not changed since and the app has not been closed.
- **If work is cut off,** by a crash or a drive that was pulled out, the next start
  puts the files right by itself and says so. If it cannot, it says where the
  files are, and you can try again or leave them as they are. Until then, some
  photos can have "(renaming)" in their names.
- **Lightroom Classic** loses track of photos that are moved or renamed outside of
  it. Do that before you import them.

**How far this is tested:** moves between drives were tested on disk images. They
were not tested with a drive unplugged in the middle, nor on network drives. For
photos you have only once, copy them, look at the copies, and remove the originals
yourself.

While photos are being moved to another drive, let no other app, such as
Lightroom, write to their folder. A sidecar written at the last moment would stay
behind in the old folder.

## What it writes, and what it never touches

**It never changes what is in a photo.** It moves, copies or renames photos, puts
them in the Trash or makes a folder only when you ask for it. Other than that, it
writes only:

- **Sidecars.** `IMG_0001.xmp` belongs to `IMG_0001.CR3`. Only the rating, the
  label and the date of that change are written; everything else in the file,
  such as Lightroom's edits, stays as it was. While saving, there is a hidden
  temporary file beside it for a moment. After a crash it can stay there, with
  `.culler-tmp` at the end of its name. It does no harm, and goes away when the
  same sidecar is saved again an hour or more later.
- **Its settings,** in `Library/Application Support/BenPhotoCuller` in your home
  folder.
- **A note in the same place,** if some ratings could not be saved when the app
  closed. The next start shows it.
- **A note about work on files,** also there, while photos are moved, copied,
  renamed or put in the Trash. If that is cut off, the next start
  puts the files right by itself and says so.
- **A note about ratings** given to photos that are on their way just then, also
  there, with a `.lock` file beside it.
- **Copies of photos** are written under a hidden name that ends in `.culler-tmp`,
  and get their own name once they are complete.

Thumbnails are kept in memory only, so they are made again after each start.

A RAW file and a JPEG or HEIC with the same name are shown as one photo and
rated together. If a sidecar is damaged, or larger than 64 MB, the app leaves it
alone, puts a warning on the photo and does not save ratings for it. If
several photos have the name of that sidecar, this holds for each of them that has
none of its own.
If a rating cannot be saved, for example on a read-only drive, a message says so
and the old rating comes back.

## The "Edited" badge

A small mark beside a photo's name means that it has edits from Lightroom or
Camera Raw. Point at the mark to read which kind:

- **Edited (approx.)** The app imitates the edits, but not exactly. Some, such as
  texture, clarity and grain, are left out. Judge the photo by it, not the final
  colors.
- **Edited (partial)** Something important is not shown, such as masks, healing
  or a creative look.

First you see the edits on the preview that the camera put into the file. RAW
photos of the **Canon EOS R5 Mark II** and the **Fujifilm GFX100S II** are then
developed from the RAW data, which comes closer to Lightroom. Photos of other
cameras stay with the preview. Details says which one you see: "Quick preview" or
"Developed from RAW".

A photo that is only cropped, rotated or corrected for its lens has no mark. The
distortion of a lens is not corrected.

Some DNG files have a preview that already contains the edits. They are then shown
twice, so the photo looks too strongly edited.

## Using the ratings in Adobe apps

- **Photos already in a Lightroom Classic catalog:** Lightroom does not take in
  new ratings by itself. Select the photos there and choose Metadata > Read
  Metadata from File. This replaces what the catalog says about them, edits
  included, with what is in the files. So *before* rating in this app, select
  the photos in Lightroom and choose Metadata > Save Metadata to File.
- **After rating here, do not use "Save Metadata to File" or "Overwrite Settings"
  in Lightroom for these photos.** Both replace the ratings from this app with
  those of the catalog. If Lightroom reports a conflict, "Import Settings from
  Disk" takes the ratings from this app. It takes the edits from the file too, so
  edits that were only in the catalog are lost.
- **JPEG, DNG, TIFF and Photoshop files on their own:** Adobe apps normally keep
  the ratings of these inside the photo itself, which this app never changes. So
  its ratings for them may not reach Adobe apps. RAW files such as CR3, NEF, ARW
  and RAF use sidecars.
- **Rejected photos:** they are marked the way Bridge does it. Lightroom keeps
  its own reject flags in its catalog, so rejections may not carry over. If you
  need them there, use a label or a star rating instead.
- **Photoshop files:** save them with "Maximize Compatibility" on. Without it,
  the file has no finished picture for other apps to show, and may look blank.

Try this with a few photos first, and keep a copy of their `.xmp` files.

## Good to know

- A photo that is still being copied into the open folder can look unfinished until
  the copy is complete. Then it is read again by itself.
- On network drives the app may not notice what other computers change. Cmd + R
  reads the folder again.
- Run only one copy of the app at a time. Two copies overwrite each other's
  settings, favorites included.

## For developers

The design is in [docs/superpowers/specs](docs/superpowers/specs), and how the
finished app is made is in [packaging](packaging/README.md).

### Build and run

On a Mac with Apple silicon and [Homebrew](https://brew.sh):

1. Install what the app is built with. Rust has to be version 1.100 or later.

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

`cargo test --workspace` runs the tests.

On Windows and Linux, `packaging/native.sh native` builds the C libraries first. The
[workflow](.github/workflows/build.yml) shows which tools that takes, and what to set
afterwards.

### Measuring the speed

`culler-bench` shows how fast the app is with one of your folders. It takes a
minute at most and only reads the folder. Quit the app first, so that the two do
not slow each other down.

```
target/release/culler-bench "path/to/folder"
```

Add `--json` for output that another program can read. It names neither the
folder nor any photo.

## License

Ben's Photo Culler is free software under version 3 of the
[GNU General Public License](LICENSE). [LICENSING.md](LICENSING.md) says in short
what that means, and how to get other terms.

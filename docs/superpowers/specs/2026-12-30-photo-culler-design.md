# BenPhotoCuller: design

The name shown to the user is "Ben's Photo Culler".

Date: 2026-12-30. Status: approved 2026-12-30.

"Decided" marks what the user asked for or chose. "Call" marks the designer's proposal, open to correction.

## Intent

A desktop photo culling app written in Rust, in the spirit of Adobe Bridge, BridgeCraft and PhotoCuller. The assumed purpose (call): get through a large shoot quickly, then take the keepers into an Adobe editor with ratings intact.

Reference workload: one shoot with about 6,450 RAW files (6,246 Canon EOS R5 Mark II CR3, about 200 Fujifilm GFX100S II RAF at roughly 100 megapixels), of which 360 have `.xmp` sidecars. 158 are rated 5 and 158 are cropped; 358 have Camera Raw edits. Shoots may be stored on external drives.

## Goals

- Decided: folders on the left, thumbnails in the middle, details on the right (preview image, file details, EXIF).
- Decided: RAW files from all cameras, plus other image formats.
- Decided: XMP sidecars drive viewing, rating and display.
- Decided: display applies ratings, labels, rotation and crop (A) and also develop edits such as exposure and white balance (B).
- Decided: staged rendering (approach 3 below).
- Call: keyboard-first culling that stays responsive on the reference shoot.

## Non-goals for version one

Creating or changing develop edits, cloud sync, AI picking, a catalog to import into, exact matching of Adobe rendering, printing, video playback. Windows and Linux were on this list at first; the user has asked for them since, with the first public release.

## Anti-goals

- Losing or damaging anything: an original photo changed, or an Adobe edit dropped from a sidecar.
- An interface that waits on decoding or on the external drive.
- An approximate rendering presented as exact.

## Constraints

- No library supports every camera. LibRaw has the broadest coverage. An unsupported RAW still appears, using its embedded preview if it has one, otherwise a placeholder with the reason.
- Adobe's color processing is private, so develop edits are approximated.
- macOS on Apple silicon first, then Windows and Linux. The core stays free of macOS-only code outside a small platform module.

## Approaches

1. **Adjust the camera's JPEG.** Fast and simple. Cannot recover clipped highlights; white balance and strong exposure changes look wrong.
2. **Develop every edited RAW.** Closest to Lightroom. Edited thumbnails arrive slowly, especially from GFX files.
3. **Both, in stages (picked by the user).** Show 1 immediately, replace it with 2 in the background. Fast and closer to Lightroom, at the cost of the most code and a possible one-time color shift.

## What the user sees

```
┌ Filter ▾ ───────────────────────────────────────────── Sort ─┐
│ ☆ ★1 ★2 ★3 ★4 ★5  ✕  ■■■■■  Edited                           │
│ File type │ Camera │ Lens │ ISO │ +             Pin   Clear  │
├ Drive › Photos › 2026 › Shoot1 ──────────────────────────────┤
├ Folders ───┬───────────────────────────────────┬ Details ────┤
│ ▾ Pictures │ [img] [img] [img] [img]           │ [ preview ] │
│   ▾ 2026   │ ★★★   ★     ✕     ★★★★★           │ name, size  │
│     Shoot1 │ [img] [img] [img] [img]           │ camera,lens │
│     Shoot2 │                                   │ ISO, f/,1/s │
├────────────┴───────────────────────────────────┴─────────────┤
│ 6,447 photos · 158 rated · 3 selected · loading 412          │
└──────────────────────────────────────────────────────────────┘
```

**Name bar** (requested by the user, as in their Fisheye Processor app): a black bar across the top of the window, above the toolbar, is also the window's title bar (requested by the user, who first had it under the gray one). Right after the red, yellow and green buttons of macOS it shows the app icon and "Ben's Photo Culler" in white at the left. It has the same measures as the bar of their Fisheye Processor app (requested by the user, so that the two apps look alike): 52 points high, the icon 32 points, the name 18 points in normal weight, 20 points of margin left and right. Calls: the three buttons stand in the middle of its height, as macOS places them in a bar that high; its height is the same in full screen where it is shown; they stay the real ones of macOS; the empty part of the bar moves the window, and a double click on it does what is set in System Settings; the window keeps its name for the Window menu, Mission Control and VoiceOver; when macOS hides the three buttons in full screen, the icon moves to the left edge; at the far right, after the "?" button, stands the version of the app in gray text, "v0.20" as in the other app (requested by the user), which is the version in `Cargo.toml` and in the bundle, and its second number goes up by one with each version the user gets; it is there in the grid and the loupe but not in full screen; the toolbar stays as it is below it; the icon is the round app icon, without the dark square around it (the user asked for the round one).

**Check for updates** (requested by the user): when the app opens, it looks once whether a newer version has been released, and if so offers to open the download page in the browser. It can be turned off. Calls:

- The check asks the releases of the app on GitHub for the latest one (drafts and early versions do not count) and compares the numbers in its tag, "v0.21", with the app's own. The address stands in one place in the code. The repository becomes public with the first release, 1.0.23 (decided by the user: the number of 0.23 goes on); until then the check finds nothing and stays silent. If the repository gets another name, GitHub sends the request on to the new address. The app follows that, but only to https on `api.github.com` and nowhere else.
- It runs in the background and never delays or blocks anything. Without internet, without an answer within 10 seconds, or with an answer that makes no sense, nothing is shown.
- It sends nothing about the user, the Mac or the photos: only the request itself, with "BenPhotoCuller" as the name of the program. It leaves no cookies and no cache on the disk. It is the only thing for which the app uses the internet.
- With a newer version, a button "Update to v0.21" stands in the black bar, left of the "?" button. No window opens and no key is taken. A click opens the page of that release in the browser; the app downloads and installs nothing by itself. Only a page of the app's own releases is ever opened.
- A click on the version number in the black bar opens a small menu: a checkbox "Check for updates when the app opens", on at first and remembered, and "Check now", which works also when the checkbox is off and answers there: "You have the latest version.", "v0.21 is available.", or "Could not check for updates."
- Turned off, the app makes no request unless "Check now" is clicked.

All three panels are resizable, and the side panels can be hidden. Dark neutral theme (call), so the interface does not tint how color is judged.

### Folders
**Path bar** (requested by the user): a bar across the window, directly above the panels, shows the full path of the open folder, for example "Drive › Photos › 2026 › Shoot". Each part is a button that opens that folder.

- Builder's calls: the path starts at the volume, with its icon and name. A path too long for the bar shortens in the middle to a "…" button that lists the hidden parts, so the volume and the last folders stay visible. Right-click offers "Copy path". On a disconnected drive the path stays visible. With "Include subfolders" on, it shows the folder that was opened.

The left panel has three tabs at its top (requested by the user, as in Bridge and BridgeCraft): **Favorites**, **Places** and **Volumes**.

- Places: home and Pictures as roots.
- Volumes: the mounted volumes as roots.
- Favorites: the folders the user has added, for quick access. A favorite opens with one click and expands to show its subfolders, like any other folder.
- A folder is added with the button on its row, by right-clicking it in any tab or on its tile in the grid, with "Add current folder" in the Favorites tab, or by dragging a folder from Finder onto that tab. It is removed the same way. Removing a favorite never touches the folder itself.
- Decided with the user: a favorite that is not available has a gray icon and a dimmed name. If its drive is not connected, that is normal, so there is no red: "Not connected" stands small at the right of the row, or a small unplugged symbol where there is no room. If the drive is there but the folder is not, the icon also has a red X. Pointing at either says why: "This drive is not connected." or "This folder was not found." Both appear and go away by themselves. A drive that is only slow to answer is shown as usual. Unavailable favorites keep their place in the list.
- A favorite with the red X offers "Locate folder…" in its right-click menu. The folder chosen takes its place in the list; nothing on the disk changes. If the missing folder was the open one, the chosen folder opens at once.
- Requested by the user: favorites can be put in any order by dragging them. While dragging, the row follows the pointer and a line shows where it will go; Esc cancels. This also works for unavailable favorites. The order is remembered.
- Builder's calls: new favorites are added at the end; two with the same name also show their parent folder; a favorite that is not available stays listed, dimmed, and works again when the drive returns (see below); an empty Favorites tab says how to add one; the tab in use is remembered; switching tabs never changes the open folder. When a folder is opened from the path bar or the grid, the panel shows it in the current tab if that tab contains it, and otherwise switches to Places or Volumes.

Folders expand lazily. Selecting one shows only its own photos; a toggle includes subfolders. The last folder reopens at launch. A disconnected volume shows a clear message and recovers when it returns.

Each row shows the icon macOS has for that folder or volume (requested by the user): home, Pictures, external drives, memory cards, and custom icons included. The same icons are used for folder tiles in the grid. They load without blocking the window, with a plain folder shape until then, and are sharp at 1x and 2x.

### Thumbnails
A virtualized grid with adjustable size. Each cell shows the image, name, stars, label color, reject mark, RAW+JPEG mark and edited badge. Sort by capture time (default), name, rating, size or date modified. Filters are described below. When a rating makes a photo leave the active filter, it stays until the selection moves on.

**Views** (requested by the user), chosen with icons at the bottom right beside the thumbnail size, and remembered:

- **Full gallery:** the grid as described above.
- **Filmstrip:** the highlighted photo fills the space, and the thumbnails stand in one row below it that scrolls sideways. The large photo works as in the loupe: click, wheel and `Z` zoom, focus point, warnings, zoomed area in the preview.
- **"Thumbnails only"**, a checkbox beside the icons, for both views: only the pictures, without names and rows of buttons, and closer together. The pictures stand side by side in rows, close to each other, without empty space around them (requested by the user after trying it with equal cells): all pictures of a row have the same height and each has the width of its own shape, so an upright photo takes less room; each row fills the width. Pictures are never cut off for this. A closed burst stack takes no more room than one photo: no edges of the photos behind it, only its number with the burst icon in the corner of the picture (requested by the user; with names shown, the edges stay). The size slider sets the height of the rows. Stars, reject mark and label stand small over the lower edge of a picture, only where there are any, on a dark ground so that they can be read on any photo.
- Calls: the filmstrip is a place to be, like the gallery, so the filters stay in the toolbar, and Space, `F` and `C` open the loupe, full screen and Compare from it and come back to it. Its keys rate what is selected, as in the gallery. The left and right arrows go through every photo, those of a closed stack too, so the strip shows each of them; those of one burst are joined by a line. Subfolders are not in the strip. The highlighted photo stays in view in the strip. The size slider changes the strip there and the thumbnails in the gallery, each remembered.
- **Map:** left out for now (decided by the user). It needs coordinates, which most cameras do not record, and map pictures from the internet.

**Filtering** (requested by the user, after BridgeCraft's filter panel, and changed by them after trying the first bar: stars and labels must be at hand all the time, "it will be quicker for my workflow"):

- **In the toolbar, always visible, one click each:** no rating and each star rating, rejected, each label and no label. Several can be on at once, such as 3 and 5 stars. Their number of photos stands under each of them, so that they are close together in a taller row (requested by the user).
- **"More filters"**, a section in the left panel under the folders, has everything else. It is always there, without a button (requested by the user, who first had it as a bar above the path bar, then behind a button). The photos stay visible and change while options are checked. Right after the labels in the toolbar stands "Clear" with an X while any filter is on; it clears all filters, those in the toolbar included, and shows how many checks are on in the section.
- **Groups in the section:** one under the other, with Edits (edited, not edited) among them, each listing its options with checkboxes and their number of photos. A click on the arrow or title folds a group; folded, it still shows how many checks are on in it. The user picks which groups are shown and in which place: a menu on the title changes or removes a group, and "+" at the top of the section adds one. Edits, File type, Camera, Lens and ISO come first. The choice, and what is folded, are remembered.
- The section scrolls as one, so that there is no list to scroll inside another. Calls: a group shows at most eight options, then "Show all 43"; checked options are always among those shown; long lists keep their search field.
- The line between the folders and the section can be dragged; the place is remembered, and a double click on it goes back to half and half. Both sides keep a least height, and the folders scroll by themselves above it. "+" and the pin stand in the title row of the section, which does not scroll.
- `P` and the panel button hide the section together with the folders; its filters stay on, and "Clear" with its number in the toolbar tells of them. How many photos are shown and are left to read or measure stands in the status bar.
- Calls for the toolbar: the buttons never move, so ratings and labels without photos stay, in gray; the distance between them is the same in every window, and the numbers are always there; the row has the same height in the gallery, the loupe and Compare; in the loupe and in full screen these filters are not shown, so that no star there can be mistaken for the rating of the photo; they look different from the stars that rate a photo.
- Aperture, shutter speed and focal length were requested by the user after trying the first filters. Calls: values that the camera display writes the same way are one option, so 1/199.8 and 1/200 are not listed twice; the focal length is the real one, without crop factor, as in the display; the ranges are there because a zoom lens leaves dozens of lengths, and like "All RAW photos" a range and single lengths can be checked together.
- Calls: the line above the section can be dragged down until only its title row is left, which then shows the number of checks, so that the folders can have the whole height; a click on the title row does the same and opens it again at its last height. Removing or changing a group clears its checks, so no check is ever out of sight without a number that tells of it. The section is not shown in the loupe or in full screen, as the left panel is not. "Sharpness" starts folded, as the section is always there and measuring every folder that is opened would keep the Mac busy for minutes; unfolding it starts the measuring, and the app remembers it.

| Section | Options |
|---|---|
| Labels | each label, no label |
| Ratings | each star rating, no rating, rejected |
| File type | all RAW photos, then each type by extension, such as CR3 or JPEG |
| Edits | edited, not edited |
| Sharpness | sharp, blurred, not sure |
| Color mode | RGB, grayscale, CMYK, Lab and others; RAW photos count as RGB, or grayscale for a monochrome sensor |
| Keywords | each keyword, no keywords |
| Copyright | each copyright notice, no copyright |
| Date created | each capture day, newest first, no date |
| Date modified | each day, newest first |
| Orientation | landscape, portrait, square |
| Aspect ratio | common ratios such as 3:2, 4:3, 16:9, 1:1, and other |
| Camera | each camera model, unknown |
| Lens | each lens, unknown |
| ISO | each value, lowest first, unknown |
| Aperture | each f-number, such as F2.8, from wide open to closed, unknown |
| Shutter speed | each speed as cameras write it, such as 1/200 or 2.5 s, from fast to slow, bulb without a time, unknown |
| Focal length | ranges first (under 24, 24 to 49, 50 to 99, 100 to 199, 200 to 399, 400 mm and longer), then each length in whole millimeters, unknown |

- Only values that occur in the open folder are listed.
- Any combination can be checked, for example 3 and 5 stars without 4. Checks within a section add up; sections narrow each other. Nothing checked in a section means no limit.
- "All keywords", in the Keywords group, shows only photos that have every checked keyword instead of any of them.
- **Sharpness** (requested by the user: see only blurred photos, or leave them out): measured at the focus point, without AI, from the picture the camera put in the file. Blurred alone shows the blurred photos; Sharp and Not sure together leave them out. Limits, found in a trial: strong blur is mostly found, slight blur is not; a photo whose focus point lies on something else than the subject can be judged wrongly. So "not sure" is an answer of its own, also for photos without a recorded focus point, the group says that it is measured at the focus point, and nothing is ever rated, rejected or deleted because of it. Calls: photos are measured in the background, after the thumbnails, and only while its group is there, unfolded and in a section that can be seen, or one of its options is checked, since a large folder takes minutes; the results are kept in memory only, until another folder is opened.
- The pin keeps the checks when another folder is opened. Without it, opening another folder clears them. Clear removes all checks.
- Builder's calls: Counts cover the whole open folder and follow new ratings. A checked option stays listed even when its count falls to 0, so it can be unchecked. The active choices are named beside "Clear" while the section cannot be seen and there is room. A group with many options has a search field.
- Orientation and aspect ratio are those of the photo as shown, after rotation and crop. A RAW+JPEG pair counts under both of its types. Keywords and copyright come from the sidecar, or from the file when the sidecar has none.
- Edits, color mode, keywords, copyright, capture date, orientation, aspect ratio, camera, lens, ISO, aperture, shutter speed and focal length need each photo to be read first. Until that is done the section says how many are left, and photos not yet read stay hidden while a check in that section is on.

**Subfolders in the grid** (requested by the user): when the open folder has subfolders, each appears as a folder icon with its name, before the photos and in name order. The builder's calls:

- Double-click, or Enter when it has the focus, opens the folder; the folder panel follows. A button and Cmd+Up go to the parent folder. Going back up puts the focus on the folder just left.
- Folder tiles have the size of a photo cell and are always listed first, whatever the photo sort. Photo filters do not hide them. They are not counted as photos.
- Arrow keys reach them. Rating, label and reject keys do nothing on a folder, and a folder is never part of a photo selection.
- They are hidden while "Include subfolders" is on, since those photos are already shown. Hidden folders and app or library packages are left out.
- A folder with only subfolders shows its tiles instead of "No photos here". Folders that appear or disappear on disk update the grid.
- Photos can be dropped on a folder tile, as on the folder panel.

### Details
Preview; file name, folder, size, dimensions, file dates; camera, lens, focal length, aperture, shutter, ISO, exposure compensation, flash, white balance, capture time, GPS as text; rating and label controls; a summary of develop edits, including those not shown. A collapsed section lists all remaining EXIF tags. Selected text can be copied.

**Camera display** (requested by the user: the basic facts, read like the LCD on the top of a camera): directly below the preview image and the rating, before all other details, stands a block that looks like the top display of a camera: a slightly sunken dark panel with rounded corners and light characters.

- It shows shutter speed and aperture large, ISO and focal length below them, all numbers in the segment shapes of a camera display, and the camera and the lens as plain text above.
- It is always as wide as the details panel (requested by the user). In a wide panel it grows no taller: the numbers keep their size, those at the right stay at its right edge, and long camera and lens names get the room.
- Values are written as cameras do: 1/200, 2"5 for two and a half seconds, F4.0, ISO 200, 50 mm.
- A value that is not known shows dashes, as a camera does without a lens. While the photo is being read, the display is there but empty, so nothing below it jumps. With several photos selected it shows the focused one's values and says so.
- Builder's calls: neutral grays only, since a tinted display would sway how colors are judged; unlit segments are faintly visible; it fits the narrowest panel, long lens names end in dots and are complete in the tooltip; the list below no longer repeats these six values; the whole display can be read by VoiceOver as one sentence.

### Full-screen and compare
Space opens a loupe with next/previous; Space or Esc closes it.

Requested by the user: a full-screen option, click to zoom, zoom with the mouse scroll, and a default zoom chosen at the top. The details are the builder's calls:

- **Full screen:** a button in the loupe's bar, and `F`, show the photo alone on the whole screen, without panels or bars, on neutral dark gray. The bar and the photo's name, rating and label appear when the pointer moves to the top edge. All rating keys work and briefly show the new rating. An option, "Open in full screen", makes Space go there directly. Esc returns to where full screen was opened from.
- **Click to zoom:** a click zooms to the default zoom, keeping the clicked point under the pointer. Another click returns to fit. Dragging while zoomed pans and never counts as a click. `Z` does the same, around the pointer, or the center if the pointer is outside the photo.
- **Scroll to zoom:** scrolling zooms around the pointer in steps, as the user asked: fit, 50%, 100%, 150%, 200%, then by 100% up to 800%. One notch of the wheel is one step. Fit is the smallest size, and sizes below it are left out. Calls: a trackpad or a mouse without notches moves one step per short stretch of scrolling, never several from one flick; pinching stays smooth, since the fingers set the size directly; a step that would hardly differ from fit (less than 10%) is left out.
- **Zoom shown:** every change of zoom, by scrolling, pinching, clicking or key, shows the percentage large and briefly near the bottom of the photo, in full screen (requested by the user) and in the loupe. Back at fit it says "Fit" with the percentage.
- **Default zoom:** a menu at the top of the loupe: 50%, 100% (initial), 200%, 300%, 400% or Fill. The bar also shows the current zoom.
- **Zoomed area in the preview:** while the photo in the loupe is zoomed in, the preview at the top of the details panel shows a rectangle around the part that is on screen (requested by the user). Dragging the rectangle moves the photo in the loupe at once. Calls: a click or drag elsewhere in the preview brings the rectangle there first; it stops at the edges; at fit there is no rectangle and nothing to drag; it is light with a dark edge, so it can be told from the focus point's frame and seen on any photo; when very small, at a high zoom, it keeps a size that can be grabbed. Full screen has no details panel, so there is no rectangle there.
- **Keep zoom:** an option, off at first, keeps the zoom and position when moving to the next photo, to compare sharpness in a series. When it is off, each photo opens at fit.
- 100% means one image pixel per physical screen pixel. These options are remembered between runs.

Compare shows 2 to 4 selected photos with synchronized zoom and pan; rating applies to the focused one.

### Faster choosing
Requested by the user from a list of suggestions. The details are the builder's calls.

- **Burst stacks:** photos taken by the same camera within half a second of the one before form a stack: one cell with the first photo or the highest rated one, and the number of photos. The gap can be set from 0.2 to 2 seconds. `G` or a click on the number opens and closes a stack; a button opens or closes all. "Keep the selected, reject the rest" (`Shift+X`) works inside an open stack and can be undone in one step. A rating, label or reject key on a closed stack changes only the photo it shows, never the hidden ones. Filters apply to photos first; stacks are made of what is left. Stacks are formed when sorted by capture time, and can be turned off. Capture times are read with their fractions of a second; photos without them never stack by the second alone.
- **Bursts in the loupe and in full screen** (requested by the user): the left and right arrows go through every photo of a burst, also when its stack is closed in the grid. After its last photo, the right arrow goes to the next photo or burst; before its first, the left arrow goes to the last photo of the one before. While the photo belongs to a burst, "3 of 8" stands at the bottom, in the loupe and in full screen. The burst icon, the same as on the button for stacks in the toolbar, stands at the left of the numbers, so that it is clear that they count the burst and not the folder (requested by the user).
- **Counters on the large photo** (requested by the user): two options, each on or off by itself. "Number in burst" shows the burst icon with "5 of 29"; "Number in folder" shows "47 of 253", the place of the photo among all photos that are shown, in their order. With both on, they stand side by side; with both off, nothing is drawn. Calls: the first is on and the second off until the user changes it; both are remembered; they apply to the loupe, full screen and the filmstrip alike, and are found under "Counters" at the top of the loupe and in the right-click menu of the large photo; the second number counts the photos in closed stacks too, as the arrows go through them, and follows the filters and the search. Calls: only photos that pass the filter count; Space on a closed stack opens the photo it shows, and the count says where in the burst that is; auto-advance and `N` go through the photos in the same way; a rating changes only the photo on screen; nothing here opens or closes a stack, and back in the grid the closed stack holds the focus and shows its best rated photo. In the grid, the arrows still go from cell to cell.
- **Focus point:** `A`, "Focus" at the top of the loupe, or a button beside the filters in the toolbar, is an option that marks where the camera focused, on the photo, on the thumbnails and in the preview of the details panel (requested by the user, the button for the thumbnails too). The button shows a focus frame, green while the option is on, and is always there. It stays on from photo to photo, is remembered when the app is closed, and leaves the zoom alone. `Shift+A` zooms to the focus point at the default zoom, and back to fit. It follows rotation and crop. Several points are all marked. A photo that does not record it, or whose point was cropped away, says so.
- **Highlight and shadow warnings:** `W` marks pure white and pure black areas in two colors. The details panel shows a small histogram. The histogram describes the image as displayed, edits included. The warnings describe the picture before the approximate edits, with the same crop and rotation, because those edits can turn a blown area gray or push normal white to the top; they show what the camera lost. Both say what they were made from: the camera's JPEG, where the RAW data may still have detail, or the RAW data. Once a photo has been developed from the RAW, the warnings describe that picture.
- **How photos are shown, in one group in the toolbar** (approved by the user): the focus point button, one for the warnings and one for the edited or original look, with the same state as their keys and the buttons in the loupe. In a narrow window the last two are in a small menu beside the focus point button. Focus point and warnings are remembered when the app is closed; the look is not, so that nobody takes an original for a photo without edits the next day.
- **Hide both side panels** (approved by the user): `P` hides the folders and the details, and brings back those that were shown before.
- **Search by name** (Cmd+F): shows photos whose file name contains the text. A pasted list of names or numbers, separated by spaces, commas or lines, shows all of them and names those not found. It combines with the filter.
- **Copy names** (Shift+Cmd+C): the file names of the selected photos, one per line, with or without extension.
- **Camera clocks** (requested by the user, who also names files by time): photos of one event taken with two cameras are in the right order although their clocks differ. "Camera clocks…" in the sort menu lists the cameras of the open folder, each body by itself, with its number of photos and a correction in days, hours, minutes and seconds, forward or back.
  - The easy way: select two photos of the same moment, one from each camera, and choose "Taken at the same moment…". The app asks which camera is right and works out the correction for the other. It shows the result, and the photos around it in the new order, before it is applied.
  - The corrected time counts everywhere in the app: sorting, bursts, the capture date filter, and the date and time in batch rename. Details shows the corrected time, marked as such, with the camera's own time beside it.
  - Nothing is written to a photo or sidecar, so other apps still see the camera's own time. The window says so, and that renaming by time carries the right order over to them.
  - Calls: a correction is remembered for the folder where it was made and the folders inside it, since a clock can be set again later; the nearest one counts. A camera without a serial number counts by its model. Changing a correction can be undone, and it never renames anything by itself. The correction is in whole seconds, as finer matching by eye is not possible; fractions of a second are kept.
- **Shortcut sheet** (requested by the user): `?` shows every key with what it does, in groups, over the window; `?`, Esc or a click closes it. It is also in the menu of the toolbar or window, for those who do not know the key. Keys do nothing else while it is open. The sheet is made from the same table as the keys themselves or checked against it by a test, so it cannot be out of date.
- **Progress:** the status bar shows how many photos have been reviewed, meaning rated, labeled or rejected, for example "1,240 of 6,246 reviewed". `N` goes to the next photo not yet reviewed.

### Keys

| Key | Action |
|---|---|
| Arrows, Shift+arrows, Cmd+click | move, extend and toggle selection |
| Cmd+A | select all photos, never folders |
| Enter, Cmd+Up | open the focused folder; go to the parent folder (in the grid only) |
| `1`-`5`, `0` | rate, clear rating or rejection |
| `X` | toggle reject |
| `6`-`9` | red, yellow, green, blue label; pressing again clears it |
| Cmd+A, Cmd+D | select all photos, unselect all (requested by the user); in the grid only |
| Space, `F`, `Z`, `C`, Esc | loupe, full screen, default zoom, compare, back |
| `G`, `Shift+X` | open or close a stack; keep the selected and reject the rest of it |
| `?` | all shortcuts |
| `A`, `Shift+A`, `W` | focus point, zoom to it, highlight and shadow warnings |
| `N`, Cmd+F, Shift+Cmd+C | next photo not reviewed, search by name, copy names |
| `O`, `P` | switch between camera original and edited look; hide or show both side panels |
| Shift+Cmd+R, Cmd+Backspace | rename the selected photos; move them to the Trash, after a question |
| Cmd+R | read the open folder again |
| Cmd+Z, Shift+Cmd+Z | undo and redo rating, label and reject changes, and work on files |

In the grid, a rating applies to the whole selection. An option (off by default) advances to the next photo after rating a single one.

### Finishing
Copy or move the selected or filtered photos to a chosen folder, with sidecars and paired files. A copy is checked by size and content hash; a move across volumes deletes the source only after that check. Name collisions are resolved up front by a choice of skip or add a suffix; never overwrite. "Move rejects to Trash" names the count and folder and asks for confirmation. There is no permanent delete.

How it is done (builder's calls):

- **What goes along with a photo:** its sidecar, the paired file, and the companions named after it: `NAME.acr`, `.thm`, `.wav` and `.aae`, and `NAME.EXT.dop` and `.pp3`. If several photos share the base name, it is not clear whose such a `NAME` file is, so it stays. The `.MOV` of a Live Photo stays behind: moving a video that the user did not pick would be worse. The message after a move says how many such files stayed in the old folder, and names one. After a copy nothing is said, as nothing is lost.
- **A new name must be free** for all files of a photo, not only for the photo: a name that a sidecar or companion of another photo is made from counts as taken. So no photo gets the sidecar of another. With a number added, all files of a photo get the same one.
- **One photo at a time, whole or not at all.** A copy is written under a temporary name, read back and compared, and only then gets its name.
- **The journal:** before anything is touched, the app writes down beside its settings what it is about to do, and removes that note at the end. If it finds one at the start, work was cut off: it brings the files of each photo together in one place by itself, and says so. Only if that fails does it say where the files are, and offer "Repair" to try again, or to leave them as they are. What it cannot decide, it names, so that the user can look. Photos that take over each other's names have "(renaming)" in theirs for a moment, which can be seen after a crash.
- **The Trash** is the one of macOS. A drive without one is refused, never replaced by deleting. "Put Back" in the Finder is not promised, as it may not know the old place; undo in the app brings photos back.
- A moved or copied file keeps its dates and extended attributes where the drive can store them. Access control lists are not kept.

### Working with files and other apps
Requested by the user: open photos in other apps, drag them out, create folders, and drag photos between folders. The rest of this section is the builder's call.

- **Open in:** a menu, also on right click, lists the apps on the computer that can open the selected photos, the default first, plus "Other..." and recently used apps. It opens the original files, all in one request. A command shows the photos in Finder.
- **Drag out:** dragging selected photos onto another app or a Finder window hands over the original image files, never a cached preview. Sidecars are not included, since most apps would reject them; an app that reads sidecars finds them beside the original. For a RAW+JPEG pair, the RAW is handed over. The other app can copy the files but not move them. Of a closed stack only the photo shown is handed over; a drop on a folder of our own asks about the hidden ones, since a move would part the burst.
- **Batch rename** (requested by the user): renames the selected photos by a pattern with variables, for example `{date}_{time}_{name}` for "20260115_143005_IMG_0001.CR3".
  - Variables: date and time of capture (with a choice of format), current name, camera's own file name part, camera, lens, ISO, aperture, shutter, focal length, rating, label, folder name, and a counter with a start and a number of digits. Any text can go between them. Patterns can be saved.
  - Date and time are the corrected ones if a camera's clock has a correction (requested by the user). The window says so, for example "The clock of the X-T5 is corrected by +1 min 20 s", and has a switch to use the camera's own time instead. If the photos come from several cameras and none has a correction, it offers "Camera clocks…".
  - A preview lists every old and new name before anything happens. Clashes, missing values and characters that are not allowed are shown there and must be solved first; nothing is ever overwritten. A name that already begins with the same date and time is pointed out.
  - Sidecars and paired files get the same new name. The extension stays. Cmd+Z undoes the whole batch. Stopping midway leaves every photo together with its sidecar.
  - The window warns that Lightroom Classic loses track of photos renamed outside it, so this belongs before the import.
- **New folder:** from the folder panel, inside the chosen folder. Renaming is possible right after creating. An existing or invalid name is explained, never overwritten.
- **Drag to a folder:** dropping on the folder panel moves photos within a drive and copies them to another drive, as Finder does. Option always copies, and Command always moves. The pointer shows the action and the number of photos. Sidecars and paired files go along. Copies, collisions and moves follow the rules under Finishing.
- Moves and copies can be undone with Cmd+Z while the files are unchanged. Progress is shown, and stopping midway leaves every photo complete in one place.
- Dragging a photo that is not selected drags that photo alone.

## Formats

- RAW: everything the bundled LibRaw supports, including CR2, CR3, NEF, ARW, RAF, DNG, ORF, RW2 and PEF.
- Others: JPEG, PNG, TIFF, HEIC/HEIF, AVIF, WebP, GIF (first frame), BMP, and PSD through its flattened composite.
- An undecodable file gets a placeholder and a readable reason. It never stops the folder from loading.

## Sidecars

- Path: Adobe's convention, `NAME.xmp` beside `NAME.CR3`. When reading, `NAME.CR3.xmp` is also accepted if the first is absent. New sidecars use the Adobe convention.
- Files with the same base name in one folder where one is RAW and one is JPEG or HEIC form a pair, shown as one photo and rated together through the shared sidecar. The RAW is the image displayed.
- Other files that share a base name (for example a JPEG and a PSD) stay separate photos. `photoshop:SidecarForExtension` says which one an existing sidecar belongs to. The app never writes one file's rating to a sidecar owned by another; it uses `NAME.EXT.xmp` for the second file.
- Read: `xmp:Rating`, `xmp:Label`, `tiff:Orientation` and the `crs:` fields below. Both attribute and element forms are valid XMP and must be read. If there is no sidecar, XMP embedded in the image is read. When both exist they are merged by group (call): rating, label, orientation, and all develop edits with crop as one group. The sidecar wins for each group it contains, so a new rating-only sidecar does not hide edits embedded in a DNG.
- Write: only rating, label and `xmp:MetadataDate`. Reject is `xmp:Rating="-1"`, as Bridge does. Labels are written as Red, Yellow, Green and Blue, Lightroom Classic's default names, because all 358 edited reference sidecars were saved by Lightroom Classic 16.0.1 (call); Bridge's default names are recognized on reading, and unknown label text is preserved and shown in gray.
- Everything else in the file, including unknown namespaces, must survive a write unchanged.
- Saves happen immediately on a background thread, by writing a temporary file in the same folder and renaming it over the old one. Before writing, the app re-reads a sidecar that changed on disk and applies its change to the new content.
- A malformed sidecar, or one of more than 64 MB, is never overwritten: the photo shows a warning and rating it is refused with the reason. If several photos share the base name of such a sidecar, it can have the rating of any of them, so this holds for each without a sidecar of its own, and no new one is made beside it. A failed save (read-only or full disk) shows a persistent error and restores the previous rating on screen.
- Originals are never modified. Consequence: Adobe apps normally keep metadata for JPEG, DNG, TIFF and PSD inside the file, so ratings written to a sidecar for those formats may not carry over. The help text says so.
- Folder watching picks up sidecars changed by other apps.
- **Refresh button** (requested by the user): a round arrow at the left end of the path bar, between the button to the parent folder and the path (requested by the user), also Cmd+R, for what watching misses, as on network drives. It reads the open folder again: new, changed and missing photos, all sidecars, photos that could not be read before, the folders in the tree that are open, and which drives and favorites are there. Calls: what has not changed on the disk keeps its picture, so nothing flickers; the highlighted and selected photos, filters, sorting, stacks and place in the list stay; ratings that wait to be saved are never lost or replaced by older ones from the disk; the arrow turns while it works, and a second click then does nothing; at the end the status bar says "Folder refreshed" with what was found, such as "2 new, 1 changed, 1 gone", or "Folder refreshed. Nothing has changed."; if the folder cannot be read, the usual message for that appears and the photos shown stay.

## Image pipeline

1. **Stage 0:** cached result if valid.
2. **Stage 1:** embedded preview, oriented and cropped, with edits approximated on it. For photos without edits this is the final result, unless there is no usable preview, in which case the RAW is decoded.
3. **Stage 2:** for edited RAWs of cameras with measured color values, LibRaw decodes to linear sensor color at the resolution needed, then a develop pass applies the edits. The result replaces stage 1. Those cameras are the Canon EOS R5 Mark II and the Fujifilm GFX100S II; for others, the result was hardly better than stage 1, so their photos stay there. A camera is added with a few measured values and exports to compare with. The pass runs on the processor, not on the graphics chip as first planned: reading the RAW takes most of the time, and nothing is done again for each frame.

Work order: the photo being viewed (for an edited RAW first its large developed image, then, when zoomed in, the pieces on screen with every pixel; the full-size image only for photos without pieces), then visible cells, then the next and previous photos and what lies around the zoomed view, then the rest of the folder. Work that is no longer wanted is cancelled or dropped. The number of simultaneous RAW decodes is limited by available memory, since GFX files are very large.

At 100% zoom, an embedded preview smaller than the photo is replaced by a full decode, with a visible loading mark. After a third of a second it says how far the wait is, in percent: from the time the last photos of that camera and kind of file took, kept in memory only, and from the pieces that have arrived where a photo is developed in pieces. It never goes back for the same view, and waits at 90% when it takes longer than usual.

### Edits applied
Decided: crop is applied whenever edits are applied to a preview, in the grid, details, loupe and compare, at both stages. The camera-original view (`O`) keeps the crop and orientation (call).

Exposure, contrast, highlights, shadows, whites, blacks (the `2012` fields); temperature and tint; vibrance and saturation; crop and crop angle; parametric and point tone curves; per-color hue, saturation and luminance. The first two groups, with vibrance, saturation and crop, are what the user's files use and must be tuned first. Process versions older than 2012 get crop and rotation only and say so.

**Sharpening** (decided with the user, who compared both with their exports and prefers the export "because it's sharper"): RAW photos rendered by this app are sharpened as their sidecar asks, with amount, radius, detail and masking; without a sidecar, with Adobe's usual values for RAW (40, 1.0, 25, 0). The measure is the export at 100%: the same crispness to the eye, without bright or dark outlines that the export does not have. Pictures from the camera's own JPEG are already sharpened and stay as they are.

### Edits not applied
Masks, healing, distortion of the lens, perspective, texture, clarity, dehaze, grain, vignette, color grading, luminance noise reduction, creative looks and AI edits. Details lists the active ones by name. Lens corrections are on in every edited file in the reference shoot, so they appear in Details only and do not change the badge. At stage 2, three things are done all the same, because without them the picture is clearly further from Lightroom's: the corners become brighter for lenses whose loss of light was measured, the colored edges that a lens draws are measured in each photo and taken away, and color noise is smoothed, as Lightroom does by default.

### Badge
Any photo shown with develop edits has an "Edited (approx.)" badge. If masks, healing, a creative look or AI edits are active, it reads "Edited (partial)". Adobe's default profiles, such as the "Adobe Color" look in the reference sidecars, do not count as a creative look: the baseline rendering is tuned to resemble Adobe Color.

### Color (call)
Images are color managed: embedded profiles (sRGB, Adobe RGB, Display P3 and others) are honored, the working output and cache are Display P3, and the window is tagged so macOS converts to the actual display. Images without a profile are treated as sRGB.

### Cache
**Nothing is cached on disk** (decided by the user). Rendered images live in memory only and are gone when the app exits, even after a crash.

Thumbnails and larger previews are kept compressed in memory, beside the smaller set of decoded images on screen. Limits: 1 GB compressed and 1.5 GB decoded, least recently used removed first; a removed image is made again when needed. While a larger RAW picture is being developed, which needs much memory itself, the decoded images are kept to 0.6 GB, but the photo being viewed and those on screen always stay. The key covers file path, size, modification time, the develop fields of the sidecar, renderer version and output size. A rating change must not invalidate an image. Returning to a folder within one run is fast; after a restart, its thumbnails are made again, visible ones first.

The only files the app writes by itself are sidecars, its settings, a short note if ratings could not be saved at exit, the note about file work that is going on (see Finishing), and one about ratings given to photos that are on their way just then (`held-ratings.json`, with a lock file). While it saves a sidecar or copies a photo to another drive, there is a hidden file ending in `.culler-tmp` beside it.

## Structure

A Cargo workspace:

| Crate | Responsibility |
|---|---|
| `culler-core` | photo model, folder scan, pairing, sort and filter, undo, the plan of file operations |
| `culler-xmp` | read sidecars and edit them without loss |
| `culler-image` | format detection, previews, decoding, metadata; LibRaw behind a safe interface |
| `culler-develop` | edit parameters to pixels, on the processor |
| `culler-app` | egui interface, job scheduling, cache, settings, carrying out file operations |

Only `culler-image` and the platform module of `culler-app` contain unsafe code. A crash in LibRaw on a corrupt file would end the app, so RAW decoding runs in a helper process that can be restarted; the file is then marked unreadable.

LibRaw is bundled with the app, not expected on the machine. The deliverable is an app to download from the releases page on GitHub. It is not notarized by Apple; the README says how to open it.

## Success criteria

Targets on this Mac with the reference shoot (calls, to be measured, not yet demonstrated):

- The grid is usable within 1 second of opening the folder, with file names and placeholders; thumbnails then fill in, visible ones first.
- Scrolling holds 60 frames per second while loading.
- A rating shows within one frame and is on disk within 1 second.
- Moving to a prefetched photo in the loupe shows an image within 100 ms.
- Memory stays under 4 GB.
- Lightroom Classic shows the ratings and labels the app writes, and all prior edits remain. This needs a manual check by the user. Photos already in a Lightroom catalog need its "Read Metadata from File" command first; the help text says so. How Lightroom treats a `-1` rejection must be checked too, since its own reject flags are not stored in XMP.
- For a sample of the user's edited photos, the user judges the stage 2 result close enough to cull by, beside an Adobe export.

## Testing

- Sidecars: round-trip tests on copies of real files, comparing everything except the changed fields; malformed, attribute-form, element-form and externally changed files.
- Develop: tests for each edit, and image comparison against Lightroom exports if the user supplies some. With exports, tuning to them is an early milestone; without them, the first version uses untuned standard math and the user's review comes later.
- Decoding: at least one real file for each main format, plus truncated files.
- File operations: collisions, cross-volume moves, full disk, read-only folders.
- Tests that need real photos find them through a local setting that is never committed. The builder may read the reference shoot and copy a small sample to a temporary folder. Sample photos and sidecars are never committed or uploaded.
- All tests use copies in temporary folders. None write to the reference shoot.
- First build task: confirm that LibRaw decodes both reference cameras. If it does not, stop and tell the user before continuing.

## Left to the builder

Crate versions, how LibRaw and libheif (both LGPL) are bound and bundled, exact develop math, thread counts, icon and spacing details.

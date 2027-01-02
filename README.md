# Flick

Three small, fast apps for photos and videos on Windows 10/11 (x64). Minimal interface, no installer, no dependencies.

| App | What it is for |
|--|--|
| [**Flick**](#flick-the-viewer) | View photos and videos and browse whole folders with the mouse wheel |
| [**Flick Image**](#flick-image) | Crop, straighten, adjust and pixelate pictures |
| [**Flick Video**](#flick-video) | Trim, join and export videos, lossless where possible |

They come in one zip and work together: right-click a picture or video in Flick and choose "Edit". The matching editor opens at the same place and size as Flick's window, and saved files show up in Flick's gallery by themselves. Each app is also a program of its own, so Flick stays as fast as before.

<!-- screenshots -->
![Flick showing a photo with the gallery at the bottom](docs/gallery.jpg)
<!-- /screenshots -->

## Getting started

Unzip the folder to a permanent location and keep the three exe files together. Then either:

- drag a photo, video or folder onto `flick.exe`, or start `flick.exe` and pick a file, or
- run `Setup.cmd`, click "Set as default" and choose Flick in the Windows settings page that opens. After that, photos and videos open in Flick with a double-click.

"Unregister" in the same window removes all of Flick's registry entries again, including your saved settings, and its thumbnail cache. After that you can delete the folder.

Flick is not code-signed, so Windows may show a "Windows protected your PC" warning the first time you start it.

The "Edit" entry in Flick only appears if the matching editor is in the same folder. If you don't need an editor, just delete its exe; an update brings it back. You can also use the editors without Flick: drop a file onto `flick-image.exe` or `flick-video.exe`.

## Flick, the viewer

<!-- screenshots -->
| | |
|--|--|
| ![Folder bar at the left edge](docs/folders.jpg)<br>Folder bar | ![Video with subtitles, timeline and volume slider](docs/video.jpg)<br>Video with subtitles, timeline and volume |
| ![File name with details](docs/details.jpg)<br>File details | ![Settings window](docs/settings.jpg)<br>Settings |
<!-- /screenshots -->

- Photos and videos in one window: browse a folder with the mouse wheel, close with a middle click
- No visible controls until you need them: gallery at the bottom, folder bar at the side, file details at the top
- HDR pictures (`.jxr`) in real HDR
- Animated GIF, WebP and PNG
- Surround sound (Dolby Digital, Dolby Digital Plus, TrueHD, DTS), also on stereo speakers and headphones
- Subtitles inside video files, with the fonts embedded in `.mkv` files
- Rules for preferred audio and subtitle tracks, for example always Japanese audio with English subtitles
- Videos can resume where you left off
- Freely assignable keys, mouse buttons and wheel combinations
- Updates from GitHub with one click, never on their own

[All functions and keys of Flick](#flick-in-detail)

## Flick Image

<!-- screenshots -->
![Flick Image with a 16:9 crop frame and the tools on the right](docs/image-crop.jpg)

| | |
|--|--|
| ![Sliders for light and color](docs/image-adjust.jpg)<br>Adjust light and color | ![Pixelated area in a picture](docs/image-pixelate.jpg)<br>Pixelate areas |
<!-- /screenshots -->

- **Crop** by dragging the edges, by typing width and height with an anchor point, or to a fixed aspect ratio such as 16:9 or your own
- **Zoom and crop in one step** with the mouse wheel
- **Straighten, rotate and mirror**
- **Adjust** exposure, brightness, contrast, highlights, shadows, saturation, temperature and sharpness
- **Pixelate** faces, license plates or anything else
- **Resize** in pixels or percent, with a quality slider and the estimated file size
- **Save** as JPG, PNG or WebP, or **copy** the result straight to the clipboard

"Save copy" creates a new file next to the original. "Replace" overwrites the original, but only after a second click. Hold Space to compare with the original.

[All functions and keys of Flick Image](https://github.com/Ruukos/Flick/blob/main/image/README.md)

## Flick Video

<!-- screenshots -->
![Flick Video with three videos joined on the timeline](docs/video-join.jpg)

| | |
|--|--|
| ![Crop frame in 9:16](docs/video-crop.jpg)<br>Crop, here to 9:16 | ![Export options with a size limit of 10 MB](docs/video-export.jpg)<br>Export options |
<!-- /screenshots -->

- **Trim** by dragging the ends of a clip, **cut out parts** from the middle
- **Join** videos: drop more files into the window and drag the clips into the order you want
- **Lossless** export when the cuts allow it: fast, and the picture stays untouched. Otherwise Flick Video tells you what would change and lets you choose
- **Crop and rotate**, or save a single frame as PNG
- **Sound**: change the volume, fade in and out, pick a track or remove it
- **Size limit**: keep the file below 10 MB, for example, to send it in a chat
- **Export** as video, sound only, GIF, WebP or APNG, as one file or one per clip

The original is never overwritten; every export is a new file. Ctrl + C copies the result, ready to paste into a chat or folder.

[All functions and keys of Flick Video](https://github.com/Ruukos/Flick/blob/main/video/README.md)

## Flick in detail

### Controls

| Input | Action |
|--|--|
| Mouse wheel | next / previous file, the gallery fades in while you scroll |
| Middle click (outside the gallery) | close |
| Right-click | menu: edit, open with, copy file, copy image, show in Explorer, delete, audio track, subtitles, sorting, repeat, mute, full screen, settings |
| Click a gallery thumbnail | jump to that file |
| Drag the gallery with the left button | flick through it with momentum; the faster the swipe and the larger the folder, the further it goes |
| Middle click on the gallery | auto-scroll: move the mouse left or right to set speed and direction, click again to stop |
| Click the picture | hide the gallery |
| Drag the picture | move the window, or pan when zoomed in |
| Drag the window edge | resize |
| Ctrl + mouse wheel | smooth zoom at the mouse position |
| Shift + mouse wheel | volume |
| Alt + mouse wheel (video) | seek: up jumps forward, down jumps back, 2 seconds per notch |
| Mouse over the timeline (video) | shows the time at that position; click or drag to seek, or use the wheel, which then seeks instead of changing the file |
| Shift + middle click | mute / unmute |
| Volume slider at the bottom right (video) | drag, click or use the wheel over it; click the speaker to mute |
| Move the mouse to the top right corner | shows minimize, maximize and close |
| Click / double-click a video | pause / full screen; if the video is zoomed in, a double-click shows all of it again |
| Double-click a photo | zoom in at the mouse (100 %, at least twice the size) / fit to window |
| Double-click, hold the second click and drag | zoom steplessly at that point: down zooms in, up zooms out (photos and videos) |
| Two fingers on a touchscreen | pinch to zoom, move both fingers to pan |
| Move the mouse to the left edge (or the right one, see below) | folder bar: the wheel scrolls through the folders, a click opens one, a double-click shows its subfolders, a right-click goes up one level |
| Move the mouse to the top center | file name with details: resolution, size, dates, camera and exposure, or length, frame rate, codec and bit rate |
| Move the mouse to the bottom edge | gallery, plus timeline and volume slider for videos |

Keyboard: left/right arrow or `A`/`D` to browse, Home/End to jump to the first or last file, Page Down/Page Up for the next or previous folder, O to switch the folder bar between left and right, `W` or up arrow to seek forward and `S` or down arrow to seek back in a video (hold to keep going), Shift + up/down arrow for volume, Space to pause, `M` to mute, `R` to toggle repeat, Delete to delete the current file, `F11` or Enter for full screen, `Esc` to leave full screen and to close.

Keys, mouse buttons and wheel combinations can be changed: right-click, "Settings …", then "Customize …". Click a field and press the new input, or right-click a field to clear it. Each input can only be used once.

The settings (right-click, "Settings …") also hold the background, the gallery, the side of the folder bar (left, right, off), the seek step (1 to 60 seconds), whether videos start from the beginning or where you left off, whether to ask before deleting, the language, preferred audio and subtitle tracks, whether the file name shows briefly at the top when a file opens, and "Check for updates".

"Copy file" works like Ctrl+C in Explorer. "Copy image" puts the picture itself on the clipboard at full resolution, ready to paste into Paint or a chat. If you edit the current file in another program, Flick reloads it when you come back.

Flick watches the open folder: new, renamed, changed and deleted files show up in the gallery by themselves after a moment, and the current picture stays where it is. If the current file itself is deleted elsewhere, Flick moves on to the next one.

Deleting moves the current file to the Recycle Bin and shows the next one. Flick asks first; tick "Don't ask again" to skip that, and turn it back on in the settings under "Before deleting". If a file cannot go to the Recycle Bin, for example on a USB stick or a network drive, there is always a prompt before it is deleted for good.

With "Start videos" set to "Where you left off", Flick remembers the position when you close a video or move on to another file, and resumes there the next time. Videos left within the first or last few seconds start from the beginning, and so do long ones left during the credits. This is off by default. A video is recognized by its file name and size, so it can move to another folder. The positions of the last 1000 videos are kept in `%LOCALAPPDATA%\Flick\places.txt`, without the file names; "Unregister" deletes the file.

All settings are remembered, as well as the size and position of the window.

The window briefly fades in and out when opening and closing, and zooming glides to its target. Both are skipped if animation effects are turned off in Windows.

### Audio and subtitles

Sound that Windows often cannot play is decoded by Flick itself: Dolby Digital, Dolby Digital Plus, Dolby TrueHD and DTS, plus every track with more than two channels. Surround sound is mixed to whatever your output has, so it is also audible on stereo speakers and headphones.

Subtitles inside video files (ASS/SSA, SRT, WebVTT, Blu-ray and DVD) are shown over the picture, using the fonts embedded in the `.mkv` file. They appear on their own if the file marks them as default. Pick another subtitle or audio track from the right-click menu.

#### Preferred tracks

Flick can pick the tracks by itself. Fill in "Preferred audio" and "Preferred subtitles" in the settings:

| Field | Example | Picks |
|--|--|--|
| Preferred audio | `jpn; Japanese` | the Japanese track |
| Preferred subtitles | `SDH eng; eng` | English subtitles for the hard of hearing, otherwise any English ones |

- Separate terms with a semicolon. The first one that matches a track wins.
- A term can be a language code (`en` and `eng` mean the same), a language name or whole words from the track title. All words of a term have to match. Upper and lower case and brackets do not matter.
- Tracks that are forced or only cover signs and songs are used last, unless the term asks for them.
- If nothing matches, Flick behaves as if the field were empty.
- "Subtitles > Off" in the right-click menu keeps subtitles off until you pick one again or edit the field.

### Sorting

The default is date taken, newest first. The date is read from the files themselves (EXIF, MP4/MOV); if there is none, the date modified is used. You can also sort by date modified, name, size, type or "Same as Explorer". All except the last can be ascending or descending.

### Background

Acrylic, Transparent, Black or Accent. "Accent" is a solid dark background with a slight tint of the Windows accent color. It stays dark in the light mode of Windows and follows when you change the accent color. "Strong acrylic" blurs more heavily and uses the official Windows interface. Windows turns acrylic off when transparency effects are disabled or energy saver is on.

### Formats

Flick uses the decoders built into Windows. JPEG, PNG, GIF, BMP, TIFF, ICO, H.264, WMV and others always work. HEIC, HEVC, AV1, WebP, AVIF, JPEG XL and camera RAW need the matching extension from the Microsoft Store; many of them are preinstalled. Animated GIF, PNG (APNG) and WebP play in full length and loop while "Repeat" is on; for animated WebP no extension is needed.

If a video does not play, Flick names the reason: the video format and the extension that is usually missing, or that the file is damaged, empty or cannot be opened. Opening a folder from the folder bar starts with its first file in the current sorting, which can be a video.

HDR pictures in JPEG XR format (`.jxr`, for example HDR screenshots taken by Windows) are shown in real HDR when HDR is switched on for the monitor. On SDR monitors, in the gallery and with "Copy image" they are converted so that highlights keep their detail.

### Why it is fast

- Decoding runs in parallel with window and GPU startup. A video opens alongside them too, and neighboring files are only prepared once it plays.
- JPEGs are scaled down to screen size while they are being decompressed; full resolution is only loaded when you zoom in.
- Up to 8 files ahead in the scroll direction are kept ready on the GPU, for videos the first frame.
- Gallery thumbnails for the whole folder are prepared in the background as soon as the gallery is used, and stay in memory (up to 192 MB). Very large folders keep the area around the current file.
- Thumbnails are also cached on disk, so they appear at once the next time. The cache is in `%LOCALAPPDATA%\Flick\thumbs` and uses at most about 256 MB. You can delete that folder at any time while Flick is closed.
- Videos use the hardware decoder and Direct3D 11. Nothing is drawn unless something changes.

## For all three apps

### Language

Flick follows the Windows display language: German on German systems, English everywhere else. You can also pick German or English yourself in the settings under "Language"; the change applies at once in Flick, and in the editors the next time they start. The editors also take over the background.

### Updates

Click "Check for updates" at the bottom of the settings. If there is a newer release on GitHub, Flick asks first, then downloads it, checks it, replaces all three apps and restarts with the same file. It never looks for updates by itself, and it makes no other network connections.

### If something goes wrong

If Flick crashes or freezes for more than five seconds, it writes `%LOCALAPPDATA%\Flick\crash.txt`. It also keeps a small log of recent sessions in `log.txt` next to it. The editors do the same in `image-crash.txt`, `image-log.txt`, `video-crash.txt` and `video-log.txt`. All of these files stay on your PC. They list what the program was doing and the file and folder names it opened. Unregister deletes them. If the connection to the graphics card is lost, Flick restarts itself with the same file.

## Building from source

    rustup target add x86_64-pc-windows-gnu
    native/build.sh
    cargo build --release --target x86_64-pc-windows-gnu

`native/build.sh` downloads and builds small static versions of FFmpeg, libass and libwebp; it needs mingw-w64, nasm, cmake, ninja and pkg-config. The editors are built the same way in the folders `image` and `video`; `video/native/build.sh` also needs meson. The release zip holds the three exe files, this readme, the license files and `scripts/Setup.cmd`. `tools/backdrop-test` is a separate helper that measures the window backgrounds on a real Windows machine. To measure timings, set the environment variable `FLICK_LOG` to a file path.

## License

[MIT](LICENSE). Third-party notices are in [THIRD-PARTY.txt](THIRD-PARTY.txt); the ones for the editors are in [image](https://github.com/Ruukos/Flick/blob/main/image/THIRD-PARTY.txt) and [video](https://github.com/Ruukos/Flick/blob/main/video/THIRD-PARTY.txt) and, in the release zip, at the end of the same file.

<!-- screenshots -->
<sub>The screenshots use the "Accent" background. Sample photos by Aniket Deole, Paul Carmona, Nick Cooper and others, from [Unsplash](https://unsplash.com) and [Pexels](https://www.pexels.com).</sub>
<!-- /screenshots -->

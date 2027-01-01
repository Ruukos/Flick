# Flick Video

A small video editor that belongs to [Flick](https://github.com/Ruukos/Flick). Cut, join, save. Nothing to install, one exe.

![Flick Video with three joined videos](https://raw.githubusercontent.com/Ruukos/Flick/main/docs/video-join.jpg)

## Start

Put `flick-video.exe` next to `flick.exe`. Flick then shows **Edit** when you right-click a video. Flick Video opens with the size and position of Flick's window.
You can also drop a video on `flick-video.exe`, or start it and drop a video into the window.

## What it does

- **Trim**: drag the ends of a clip.
- **Cut out parts**: split at the playhead (T), select the part, press Delete.
- **Join**: drop more videos into the window. They are added at the end and saved as one video.
- **Reorder**: drag a clip to another place.
- **Crop** the picture, freely or to a fixed aspect ratio.
- **Rotate** in steps of 90°, **save the current frame** as PNG next to the video.
- **Sound**: change the volume, fade in and out, pick one audio track, or remove the sound. The picture stays lossless.
- **Copy** the result with Ctrl + C and paste it into a chat or folder.

The small arrow next to **Export** opens more options:

- **Sound only**: saves just the audio track, without re-encoding it.
- **GIF, WebP, APNG**: a short clip as an endless animation. Starts at 480p and 15 frames/s, because animations get large quickly.
- **Separate files**: saves every part as its own file instead of one joined video.
- **At most**: keeps the file below a size you choose, for example 10 MB. Resolution and frame rate are lowered only if needed.
- **Resolution** and **Frames/s**: for example 4K to 1080p.

Flick Video never overwrites your original. An export is always a new file.

## Lossless or frame-accurate

**Lossless** copies the video data as it is. It is fast and the picture stays untouched. Such a cut can only begin at a keyframe, so a clip may start a little earlier and end a little later than you marked it.

**Frame-accurate** cuts exactly where you marked it, but encodes the video again, on the graphics card if possible.

If your cuts fit, Flick Video simply saves lossless. If they do not, or if the clips differ in size or format, it tells you what would change and lets you choose. While you drag the start of a clip it snaps to keyframes; hold Alt to place it freely.

## Controls

| | |
|---|---|
| Space, click | Play / pause |
| A / D, Left / Right, Ctrl + wheel | One frame back / forward |
| W / S, Up / Down, wheel | Jump (step as set in Flick) |
| Home / End | Start / end |
| I / O | Set start / end of the clip here |
| T | Split here |
| Delete | Remove the selected clip |
| C | Crop (Enter keeps it, Esc cancels) |
| R | Rotate |
| M, Shift + middle click | Sound off / on |
| Shift + wheel | Volume |
| P | Save this frame as PNG |
| Ctrl + O | Add videos |
| Ctrl + S | Export |
| Ctrl + C | Copy the result as a file |
| E | Export options |
| Ctrl + Z / Ctrl + Y | Undo / redo |
| Double click | Maximize |
| Esc, middle click | Close |

Language, background, volume and step are taken from Flick.

## Formats

Opens mp4, mov, mkv, webm, avi, ts, wmv, flv and similar files. Saves mp4, mov, mkv or webm, like the first clip.

If something goes wrong, `%LOCALAPPDATA%\Flick\video-log.txt` says what happened.

## Build

On Linux with Rust (target `x86_64-pc-windows-gnu`), mingw-w64, nasm, meson, ninja, cmake and pkg-config:

```
native/build.sh
cargo build --release --target x86_64-pc-windows-gnu
```

License: MIT. Third-party licenses are in `THIRD-PARTY.txt`.

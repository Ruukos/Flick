# Flick Image

A small image editor that belongs to [Flick](https://github.com/Ruukos/Flick). Nothing to install, one exe.

![Flick Image with crop frame and tools](https://raw.githubusercontent.com/Ruukos/Flick/main/docs/image-crop.jpg)

## Start

Put `flick-image.exe` next to `flick.exe`. Flick then shows **Edit** when you right-click a picture. Flick Image opens with the size and position of Flick's window.
You can also drop a picture on `flick-image.exe`, or start it and pick a file.

## What it does

- **Crop**: drag the edges or corners, or type width and height. The grid of dots next to the numbers sets the point the crop shrinks from. Fixed aspect ratios or your own, for example 21:9.
- **Straighten, rotate, mirror**
- **Adjust**: exposure, brightness, contrast, highlights, shadows, saturation, temperature, sharpness. Double-click a slider to reset it.
- **Pixelate** areas, for example faces or license plates.
- **Image size** in pixels or percent, and the quality for JPG and WebP with the estimated file size.
- **Save** as JPG, PNG or WebP, or **copy** the result to the clipboard.

"Save copy" creates "Name (edited)" next to the original. "Replace" overwrites the original after a second click. The date taken and camera data are kept for JPG, PNG and WebP. HDR pictures (`.jxr`) are saved as normal pictures without HDR.

## Controls

| | |
|---|---|
| Wheel | Crop: zoom into the picture and crop it at the same time. Other tabs: zoom the view |
| Ctrl + wheel | Zoom only the view |
| Shift while dragging, L | Keep the aspect ratio once / always |
| Arrow keys | Move the crop by 1 pixel, with Shift by 10 |
| X | Swap portrait and landscape |
| R, Shift + R | Rotate right / left |
| H / V | Mirror horizontally / vertically |
| 1 / 2 / 3 | Crop, Adjust, Pixelate |
| Hold Space | Show the original |
| Right-click or Delete | Remove a pixelated area |
| Ctrl + C / Ctrl + S | Copy to clipboard / save a copy |
| Ctrl + Z / Ctrl + Y | Undo / redo |
| Drag the file name | Move the window |
| Middle click | Close |

Language and background are taken from Flick. If something goes wrong, `%LOCALAPPDATA%\Flick\image-log.txt` says what happened.

## Build

On Linux with Rust (target `x86_64-pc-windows-gnu`) and mingw-w64:

```
cargo build --release --target x86_64-pc-windows-gnu
```

License: MIT. Third-party licenses are in `THIRD-PARTY.txt`.

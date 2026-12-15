# MediaMill

[![Crates.io](https://img.shields.io/crates/v/mediamill.svg)](https://crates.io/crates/mediamill)
[![CI](https://github.com/aaaleid/mediamill/actions/workflows/ci.yml/badge.svg)](https://github.com/aaaleid/mediamill/actions/workflows/ci.yml)

A terminal UI for converting and compressing videos and images.

MediaMill uses **SVT-AV1** for its default video preset and its own AVIF pipeline for
images. It is built for one job: shrinking media while keeping it visually close to
the source, with outputs kept separate from the originals.

![MediaMill browser interface](docs/screenshot.png)

Before encoding, MediaMill runs a dependency check:

```console
$ mediamill --check
```

It requires FFmpeg, FFprobe, and ImageMagick 7. AVIF output uses
[`avifenc`](https://github.com/AOMediaCodec/libavif) when present and falls back to
FFmpeg otherwise. The binary is tested on Linux.

## Features

- Browse folders, move between directories, and select files across folders.
- Compress and convert both videos and images in one batch.
- CPU AV1 via SVT-AV1, plus HEVC and H.264 profiles for compatibility.
- AVIF, WebP, JPEG, and PNG image output.
- Optional downscaling, metadata stripping, audio handling, and controlled overwrites.
- Live progress, speed/FPS, ETA, cancellation, and a per-file final report.
- Never writes back over a source file.
- Missing tools are reported by `--check` and inside the help panel.
- Honours [`NO_COLOR`](https://no-color.org/) through the terminal backend. The UI
  remains usable without colour: list cursors are also marked with a `›` gutter.

## Requirements

| Tool | Required | Purpose |
| --- | --- | --- |
| `ffmpeg` | Yes | Video and AVIF fallback encoding |
| `ffprobe` | Yes | Video metadata and progress |
| `magick` (ImageMagick 7) | Yes | Image conversion |
| `avifenc` (libavif) | Recommended | AVIF images with alpha |

FFmpeg must include the encoders used by the profiles you pick:

```console
$ ffmpeg -encoders | grep -E 'libsvtav1|libx265|libx264'
```

Image input support follows the installed ImageMagick delegates. AVIF inputs are
decoded through FFmpeg before they enter the image pipeline, so they work even when
ImageMagick was built without AVIF support.

## Installation

Install the published crate:

```console
cargo install mediamill
```

Build from a checkout:

```console
git clone https://github.com/aaaleid/mediamill.git
cd mediamill
cargo install --path .
```

Or install directly with Cargo:

```console
cargo install --git https://github.com/aaaleid/mediamill.git
```

This project uses Rust edition 2024 and needs Rust 1.85 or newer.

## Usage

```console
mediamill                       # open the current directory
mediamill ~/Videos              # open a folder
mediamill /media/archive/clip.mp4
mediamill ~/Videos --output processed --strip-metadata
mediamill --check               # report external tool versions and exit
```

`mediamill` keeps its settings in memory. Use the browser to select files, use `Tab`
to move into the Output pane, and press `r` to start the batch.

### Keys

| Context | Keys | Action |
| --- | --- | --- |
| Files | `↑`/`↓`, `j`/`k` | Move |
| Files | `Enter` | Open a folder / toggle the selected file |
| Files | `Space` | Toggle the selected file |
| Files | `a` / `u` | Select all media here / clear the whole selection |
| Files | `←` or `Backspace` / `→` | Parent folder / enter a folder |
| Files | `.` | Show or hide dotfiles |
| Files | `PgUp` / `PgDn`, `Home` / `End` | Move by ten / jump to an end |
| Settings | `↑`/`↓`, `j`/`k` | Choose a setting |
| Settings | `←`/`→`, `h`/`l` | Change a value |
| Settings | `PgUp` / `PgDn` | Change quality by 5 |
| Settings | `Enter` / `Space` | Cycle, edit, or toggle the selected setting |
| Any | `Tab` | Switch between Files and Settings |
| Any | `?` | Open help |
| Any | `r` | Start encoding the selected files |
| Any | `q` | Quit (from a report; while encoding it cancels) |
| Any | `Ctrl+C` | Cancel a running batch, or quit |
| Encoding | `Esc` | Cancel the current job and stop the queue |
| Report | `↑`/`↓`, `PgUp`/`PgDn` | Scroll the results |
| Report | `Enter`, `Esc`, `←`, or `Backspace` | Return to the browser |

Selection persists while browsing, so files can be gathered from several folders.
Relative output folders are resolved separately for each source file.

### Settings

| Setting | Notes |
| --- | --- |
| Video profile | AV1 Archive, AV1 Compact, HEVC Broad, or H.264 Broad |
| Video CRF | 0–51. Lower means better quality and a larger file |
| Video max edge | Original, 2160, 1440, 1080, 720, or 480 px |
| Image profile | AVIF, WebP, JPEG, or PNG |
| Image quality | 1–100; ignored by the lossless PNG profile |
| Image max edge | Original, 2160, 1440, 1080, 720, or 480 px |
| Audio | Auto, AAC 256k, or Mute (videos) |
| Output folder | Defaults to `mediamill-output` beside each source |
| Overwrite | Off by default. Replaces existing output files only |
| Strip metadata | Removes EXIF/GPS/timestamps and other tags |

Changing a profile resets its quality value to that profile's default. A selected
profile only affects future batches.

`Audio: Auto` copies AAC streams untouched and transcodes other codecs to AAC 256k
inside the MP4 container.

### Profiles

| Video profile | Encoder | Default quality | Output |
| --- | --- | --- | --- |
| AV1 Archive | `libsvtav1` preset 6, tune VQ | CRF 24, 10-bit | MP4 |
| AV1 Compact | `libsvtav1` preset 8, tune VQ | CRF 30, 10-bit | MP4 |
| HEVC Broad | `libx265` preset medium | CRF 21, 10-bit, `hvc1` tag | MP4 |
| H.264 Broad | `libx264` preset medium | CRF 20, 8-bit | MP4 |

| Image profile | Encoder | Default quality | Output |
| --- | --- | --- | --- |
| AVIF | `avifenc` quality scale, or FFmpeg/SVT-AV1 CRF fallback | 60 | `.avif` |
| WebP | ImageMagick / libwebp | 82 | `.webp` |
| JPEG | ImageMagick / libjpeg | 86 | `.jpg` |
| PNG | ImageMagick / libpng | lossless | `.png` |

AV1 Archive is the default for a reason: on high-bitrate 4K phone footage it can
produce large savings while retaining detail. Use AV1 Compact for smaller files and
HEVC/H.264 when a target device needs broader compatibility. CPU encoding is used
throughout. Hardware encoders are intentionally not part of the profiles.

## Outputs and safety

- The default output folder is `mediamill-output` next to each source file.
- A converted file keeps the source stem and takes the profile's extension, for
  example `clip.mov` → `mediamill-output/clip.mp4`.
- If a target already exists and **Overwrite** is off, it is skipped and reported.
  When nothing remains to encode, the reason is shown in the status line. If two
  selected inputs resolve to the same target, the second is skipped.
- A target that is the same file as its source is never written, even with
  **Overwrite** enabled.
- Encoding happens in a hidden temporary file in the target folder. Only a
  successful encode is moved into place; failed and cancelled jobs are cleaned up.
- Video outputs are always MP4. Subtitles, data streams, and attachments are not
  carried over. Audio is handled as described above.
- Images use the first frame of an animated input.
- `avifenc` preserves alpha in AVIF output. The FFmpeg AVIF fallback writes an
  opaque image and is intended only when `avifenc` is unavailable.
- HDR-specific signalling is not managed by the profiles. They are tuned for SDR
  material and normal delivery rather than HDR mastering.

Transcoding is lossy. Keep irreplaceable originals somewhere else if the bytes
matter, not just the picture.

## Development

```console
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The ignored integration tests exercise real encoders and need FFmpeg, FFprobe,
ImageMagick 7, and `avifenc`:

```console
cargo test --test encode_smoke -- --ignored
```

External tools are located with `tools::on_path` before they are used. MediaMill is
fully local and makes no network requests.

## License

MIT. See [LICENSE](LICENSE).

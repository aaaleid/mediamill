# MediaMill

[![Crates.io](https://img.shields.io/crates/v/mediamill.svg)](https://crates.io/crates/mediamill)
[![CI](https://github.com/aaaleid/mediamill/actions/workflows/ci.yml/badge.svg)](https://github.com/aaaleid/mediamill/actions/workflows/ci.yml)

A terminal UI for converting and compressing videos and images.

MediaMill discovers the encoders, hardware backends, devices, filters, and containers
that the installed FFmpeg reports. Video settings are not a fixed set of built-in
quality profiles: you choose a codec, then an encoder, a pipeline device, the decode
and scaling stages, and any FFmpeg encoder options you want.

Before encoding, MediaMill checks the external tools:

```console
$ mediamill --check
```

It requires FFmpeg, FFprobe, and ImageMagick 7. AVIF output uses
[`avifenc`](https://github.com/AOMediaCodec/libavif) when present and falls back to
FFmpeg otherwise. The binary is tested on Linux.

## Capability discovery

Every time MediaMill starts, it asks FFmpeg for its catalog:

- video encoders from `ffmpeg -encoders`
- codec names, flags, and descriptions from `ffmpeg -codecs`
- audio decoder availability from `ffmpeg -codecs`
- hardware acceleration methods from `ffmpeg -hwaccels`
- filters from `ffmpeg -filters`
- containers from `ffmpeg -formats`
- encoder-specific pixel formats and AVOptions from `ffmpeg -h encoder=NAME`

It also enumerates the platform devices it can identify:

| Backend | Device discovery |
| --- | --- |
| NVENC/CUDA | NVIDIA GPUs from `/proc/driver/nvidia/gpus`, otherwise the system default |
| VAAPI | DRM render nodes under `/dev/dri`, with their PCI addresses |
| QSV | Intel render nodes, otherwise the system default |
| AMF | system default |
| VideoToolbox | system default |
| Vulkan | system default |

Use the diagnostic command to print this report without starting the UI:

```console
$ mediamill --capabilities
```

The report also prints the hardware scaling filters FFmpeg advertises. Discovery is
structural: MediaMill does not run trial encodes for every hardware combination.
A device listed by FFmpeg can still be rejected by the driver when a job runs. In
that case FFmpeg's error is reported for that file; MediaMill does not silently
retry with a different encoder or with the CPU.

## Features

- Browse folders, move between directories, and select files across folders.
- Select a folder tree recursively, including mixed videos and images.
- Compress and convert both videos and images in one batch.
- Select from every video encoder FFmpeg reports, grouped by codec and backend.
- See FFmpeg codec descriptions, properties, and backend availability, with a small
  curated "Best for" guide for common codecs.
- Select a specific pipeline device for hardware encoders.
- Choose software or hardware decode and scale stages where they are implemented.
- Edit the encoder's own AVOptions and rate controls; there is no universal quality
  slider.
- Choose the output container and pixel format.
- AVIF, WebP, JPEG, and PNG image output.
- Optional downscaling, metadata stripping, audio handling, and controlled overwrites.
- Live progress, speed/FPS, ETA, cancellation, and a per-file final report.
- Never writes back over a source file.
- Missing tools are reported by `--check` and inside the help panel.
- Honours [`NO_COLOR`](https://no-color.org/) through the terminal backend. The UI
  remains usable without colour: list cursors are also marked with a `›` gutter.
- Remembers the chosen encoder and device for each codec.
- Saves and loads user-created presets containing every current encoding setting.

## Requirements

| Tool | Required | Purpose |
| --- | --- | --- |
| `ffmpeg` | Yes | Video and image encoding, capability discovery |
| `ffprobe` | Yes | Video metadata and progress |
| `magick` (ImageMagick 7) | Yes | Image conversion |
| `avifenc` (libavif) | Recommended | AVIF images with alpha |
| `libheif` | For HEIC/HEIF input | ImageMagick HEIF decoder |
| `libjxl` | For JPEG XL input | ImageMagick JPEG XL decoder |
| `libjpeg-turbo` | For JPEG input/output | ImageMagick JPEG support |
| `libpng` | For PNG input/output | ImageMagick PNG support |
| `libtiff` | For TIFF input | ImageMagick TIFF support |
| `libwebp` | For WebP input/output | ImageMagick WebP support |

Every video encoder in the picker comes from the installed FFmpeg build. To see
which encoders and hardware backends are available:

```console
$ ffmpeg -encoders
$ ffmpeg -hwaccels
$ ffmpeg -filters
$ mediamill --capabilities
```

Image input support follows the installed ImageMagick delegates. The libraries
above are optional ImageMagick dependencies on Arch and similar distributions;
installing `imagemagick` alone may leave the corresponding image formats without a
working decoder. Run `mediamill --check` after installation to see per-format
support and installation hints. AVIF inputs are decoded through FFmpeg before they
enter the image pipeline, so they work even when ImageMagick was built without AVIF
support.

For Arch/Omarchy, the complete image and video dependency set used by the release
screenshots is:

```console
sudo pacman -S --needed ffmpeg imagemagick libpng libheif libjxl libjpeg-turbo libtiff libwebp libavif
```

Cargo installs the MediaMill binary but cannot install these system libraries.
Run `mediamill --check` after installing to verify each image format before
encoding.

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
mediamill --check               # report tools, versions, and image format support
mediamill --capabilities        # print discovered encoders, devices, and containers
```

Use the browser to select files, use `Tab` to move into the Encoding pane, and press
`r` to start the batch.

The initial selection prefers AV1 with `libsvtav1` when the build offers it, then
H.264 or HEVC software encoders. This is only the starting point; it is not a quality
ranking. Encoder/device choices you make are remembered per codec.

### Keys

| Context | Keys | Action |
| --- | --- | --- |
| Files | `↑`/`↓`, `j`/`k` | Move |
| Files | `Enter` | Open a folder / toggle the selected file |
| Files | `Space` | Toggle the selected file |
| Files | `a` / `u` | Select all media here / clear the whole selection |
| Files | `A` / `U` | Select a folder tree / remove selected files under that tree |
| Files | `←` or `Backspace` / `→` | Parent folder / enter a folder |
| Files | `.` | Show or hide dotfiles |
| Files | `PgUp` / `PgDn`, `Home` / `End` | Move by ten / jump to an end |
| Settings | `↑`/`↓`, `j`/`k` | Choose a setting |
| Settings | `Enter` / `Space` | Open the picker, edit the folder, or toggle |
| Settings | `←`/`→`, `h`/`l` | Change image quality by one |
| Settings | `PgUp` / `PgDn` | Change image quality by five |
| Picker | `↑`/`↓`, `PgUp`/`PgDn`, `Home`/`End` | Move |
| Picker | `Enter` / `Esc` | Select / cancel |
| Encoder options | `↑`/`↓`, `PgUp`/`PgDn`, `Home`/`End` | Move |
| Encoder options | `Enter` / `Esc` | Edit the selected option / go back |
| Option editor | `Enter` / `Esc` | Save / cancel |
| Option editor | empty value | Remove the override and restore the FFmpeg default |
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

### Recursive folder selection

Press `A` in the Files pane to scan a folder tree:

- On a highlighted folder, it selects all media in that folder and its descendants.
- On a file or `..`, it selects the current folder and its descendants.

The scan adds to the current selection; it does not replace it. Press `U` with the
same target to remove selected files under that tree. `u` still clears everything.

The scan runs in the background with progress in a modal panel. `Esc` cancels without
changing the selection; results are applied only after the scan completes. Hidden
files and folders follow the current hidden-file mode. Symlinked files and folders
are not followed during the recursive scan. The active output folders are skipped
so previously generated media is not selected again. Unreadable folders are counted
and reported. Unsupported files, including non-media files, are ignored.

Recursive selection only changes which files are selected. Relative output folders
remain relative to each source, absolute output folders keep their current flat
mapping, and the existing collision checks still apply.

### Settings

| Setting | Notes |
| --- | --- |
| Preset | Load a saved preset or save the current settings under a name |
| Video codec | Every codec that has at least one encoder in the installed FFmpeg, grouped into common and other codecs |
| Video encoder | Every matching encoder, with its backend |
| Pipeline device | The devices discovered for the selected hardware backend |
| Decode | Software, or hardware for NVENC/CUDA and VAAPI when supported |
| Scale | Software, or the hardware scaler for NVENC/CUDA and VAAPI. Requires a video max edge |
| Video max edge | Original, 2160, 1440, 1080, 720, or 480 px |
| Pixel format | Encoder-supported software formats; hidden when hardware frames decide the format |
| Encoder options | FFmpeg AVOptions reported by `ffmpeg -h encoder=NAME` |
| Container | Curated list of FFmpeg muxers and their extensions |
| Audio | Auto, AAC 256k, Opus 160k, or Mute |
| Image format | AVIF, WebP, JPEG, or PNG |
| Image quality | 1–100; PNG is lossless and ignores this value |
| Image max edge | Original, 2160, 1440, 1080, 720, or 480 px |
| Output folder | Defaults to `mediamill-output` beside each source |
| Overwrite | Off by default. Replaces existing output files only |
| Strip metadata | Removes EXIF/GPS/timestamps and other tags |

Changing the encoder clears the per-selection encoder options, resets hardware stages,
and chooses the first device for the new backend unless a saved device is valid.
Changing the codec uses the saved encoder/device choice for that codec when it is
still available. Otherwise it prefers the previous encoder's backend when that
backend offers an encoder for the new codec, then a software encoder, then the first
available encoder.

Image format changes reset image quality to that format's starting value. A selected
setting only affects future batches.

`Audio: Auto` uses container-compatible audio. AAC containers copy AAC and encode
other codecs to AAC 256k. WebM and Ogg copy Opus/Vorbis and otherwise encode Opus
160k. `AAC 256k` is not offered for WebM/Ogg, and `Opus 160k` is offered only for
MP4, MOV, Matroska, WebM, and Ogg.

Audio tracks are mapped only when the installed FFmpeg reports a decoder for their
codec. Tracks with no available decoder are omitted from the output and listed in
the job report instead of aborting the entire conversion. Video uses FFmpeg's
preferred video-stream scoring, including default disposition and resolution,
rather than assuming the first video stream is the main picture.
`AAC 256k` and `Opus 160k` require their FFmpeg audio encoder to be present and are
disabled otherwise. If an Auto-mode encoder is missing, MediaMill preserves tracks
that can still be copied and reports the tracks it had to omit.

#### Codec guidance

The codec picker has two sections: common codecs first, then all other codecs that
have an encoder in the installed FFmpeg. Nothing is hidden. For every codec the
picker shows a short description next to the name and a fuller detail pane for the
selected entry.

The technical description is generated at startup from the installed FFmpeg:

- codec name, long description, and flags from `ffmpeg -codecs`
- encoder count from `ffmpeg -encoders`
- software and hardware backends present on this machine
- codec properties: lossy/lossless modes, intra-only, and encode/decode support

Codecs without an FFmpeg description show "No FFmpeg description reported". Long
codec names that exceed the picker width are truncated in the row; the detail pane
contains the full value.

The **"Best for (guidance)"** line is editorial. It covers a small set of common
codecs and is intentionally not generated from codec flags:

| Codec | Best for (guidance) |
| --- | --- |
| H.264 / AVC | Broad playback compatibility on phones, browsers, TVs, and older devices |
| HEVC / H.265 | 4K delivery and Apple ecosystems; playback support depends on the device |
| AV1 | Modern web and streaming; requires recent player or hardware support |
| VP9 | Web video |
| MPEG-2 | Legacy broadcast and DVD workflows |
| ProRes | Editing and post-production intermediates |
| FFV1 | Lossless archiving |
| Motion JPEG | Cameras and frame-accurate capture |

This is guidance, not a guarantee. Codec-level lossless flags mean the codec
supports lossless mode; they do not mean the selected encoder or options will use a
lossless mode. Hardware availability is specific to this FFmpeg build and machine.

#### Encoder options

The encoder options editor lists every AVOption FFmpeg reports for the selected
encoder. It includes rate controls such as `cq`, `rc`, `crf`, `preset`, profile and
level controls. Encoder parameters are passed to FFmpeg as individual arguments.
Entering an empty value removes the override so FFmpeg uses its own default.

Device selection and fallback policy are not arbitrary encoder options. MediaMill
manages them through the Pipeline device and Decode/Scale settings. Integer and float
options with a reported range are checked before the value is stored.

For common controls, the detail pane adds a plain-language explanation. Lower
CRF/CQ/QP values generally produce larger files; the relationship is not fixed.
`CRF`, `CQ`, and `QP` are codec-specific rate controls, not compression-ratio
values. A 60-second output at 8 Mb/s is about 57 MiB of video
(`8,000,000 × 60 ÷ 8`), excluding audio and container overhead. Actual bitrate and
size depend on the source and all selected encoder options, so MediaMill does not
display a guaranteed compression ratio.

#### Per-codec defaults

The chosen encoder and device for a codec are stored after you change them. They are
read back when the same codec is selected later, and used for the initial codec at
startup when valid. The file is:

```console
${MEDIAMILL_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/mediamill}/defaults.json
```

`MEDIAMILL_CONFIG_DIR` overrides the directory. The file contains only the per-codec
encoder and device choices. Other settings and encoder options remain in memory for
the current run unless saved as a preset.

#### Presets

The **Preset** row at the top of the Encoding pane opens a picker containing:

- **Save current settings…** to create or overwrite a named preset
- every saved preset, sorted by name

A preset stores every current encoding setting: codec, encoder, pipeline device,
decode/scale stages, max edge, pixel format, encoder AVOptions, container, audio,
image settings, output folder, overwrite, and metadata stripping. It does not store
selected files, queued files, or results. There are no built-in presets.

Saving asks for a name. An existing name is overwritten. The current configuration
must pass the same validation used to start encoding. The Preset row shows the
loaded preset name, or `name (modified)` when any setting differs from the saved
snapshot.

Loading validates the stored encoder, device, container, audio combination, and
hardware stages against the current FFmpeg build and machine. An invalid preset is
still listed, but disabled with the reason in the detail pane, and cannot be
applied. Loading never falls back to a different encoder or device. Per-codec
encoder/device defaults remain a separate store and are not rewritten by loading a
preset.

Presets are stored in:

```console
${MEDIAMILL_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/mediamill}/presets.json
```

A malformed preset file is reported when the Preset picker is opened or a preset is
saved; MediaMill will not overwrite an unreadable file.

## Pipeline support

MediaMill offers every video encoder reported by FFmpeg. The table shows which
pipeline stages are wired for each hardware backend:

| Backend | Encoder selection | Device selection | Hardware decode | Hardware scale | Software decode/scale |
| --- | --- | --- | --- | --- | --- |
| NVENC/CUDA | Yes | CUDA device | Yes | `scale_cuda` | Yes |
| VAAPI | Yes | DRM render node | Yes | `scale_vaapi` | Yes |
| QSV | Yes | Render node / system | No | No | Yes |
| AMF | Yes | System default | No | No | Yes |
| VideoToolbox | Yes | System default | No | No | Yes |
| Vulkan | Yes | System default | No | No | Yes |

Hardware frames stay on the selected device. Where a pipeline crosses between
hardware and CPU frames, MediaMill inserts the corresponding `hwupload`,
`hwdownload`, `hwupload_cuda`, or format conversion explicitly. The Pixel format row
reflects whether the encoder receives software or hardware frames.

NVENC/CUDA and VAAPI have the hardware decode and scale stages wired end to end. The
other hardware backends currently use software decode and scaling and then encode on
the selected hardware. VideoToolbox encoding explicitly disables FFmpeg's software
fallback (`-allow_sw 0`). No hardware encoder is retried with the CPU when it fails.

This is deliberately not a claim that every device can encode every codec. The
installed FFmpeg, driver, and hardware ultimately decide. A selected combination
that cannot initialize fails the job with the FFmpeg error.

## Images

Images are a separate pipeline:

| Image output | Path | Starting quality |
| --- | --- | --- |
| AVIF | `avifenc`, or FFmpeg/libsvtav1 fallback | 60 |
| WebP | ImageMagick / libwebp | 82 |
| JPEG | ImageMagick / libjpeg | 86 |
| PNG | ImageMagick / libpng | lossless |

Images do not expose hardware encode, decode, or scale stages. Animated inputs use
the first frame. AVIF output preserves alpha with `avifenc`; the FFmpeg fallback
writes an opaque image and is intended only when `avifenc` is unavailable.
When ImageMagick cannot load a decoder, MediaMill reports the affected format and
the required library in `--check` and skips those image inputs with a specific
reason instead of failing inside ImageMagick.

## Outputs and safety

- The default output folder is `mediamill-output` next to each source file.
- A converted file keeps the source stem and takes the selected video container's
  extension or the selected image format's extension, for example `clip.mov` →
  `mediamill-output/clip.mp4`.
- If a target already exists and **Overwrite** is off, it is skipped and reported.
  When nothing remains to encode, the reason is shown in the status line. If two
  selected inputs resolve to the same target, the second is skipped.
- A target that is the same file as its source is never written, even with
  **Overwrite** enabled.
- Encoding happens in a hidden temporary file in the target folder. Only a
  successful encode is moved into place; failed and cancelled jobs are cleaned up.
- Before encoding, MediaMill probes the selected video streams, validates the
  chosen encoder/container combination with a short synthetic encode, runs a short
  canary for hardware pipelines, and decodes AVIF inputs. Files with audio tracks
  that cannot be decoded are listed in a Preflight review. `Enter` continues with
  the available files and `Esc` returns to the browser. Preflight runs synchronously
  and can pause briefly on large or hardware-heavy batches.
- Video outputs use the selected FFmpeg muxer. Subtitles, data streams, and
  attachments are not carried over.
- MP4, MOV, and 3GP outputs use the MP4 fast-start layout.
- Video audio is handled by the selected Audio mode.
- HDR-specific signalling is not managed. The controls expose FFmpeg options, but
  colour metadata, mastering displays, and HDR delivery are the user's
  responsibility.

Transcoding is lossy. Keep irreplaceable originals somewhere else if the bytes
matter, not just the picture.

## Screenshots

Each release adds versioned captures from the release binary. The screenshots use
synthetic demo media only and contain no personal paths or files. They are attached
to the GitHub Release for that version rather than committed to Git, so the
repository does not grow with every release.

![MediaMill 0.7.0 main interface after recursive selection](https://github.com/aaaleid/mediamill/releases/download/v0.7.0/v0.7.0-main.png)

![MediaMill 0.7.0 preflight warning for an undecodable audio track](https://github.com/aaaleid/mediamill/releases/download/v0.7.0/v0.7.0-preflight.png)

![MediaMill 0.7.0 help showing recursive selection](https://github.com/aaaleid/mediamill/releases/download/v0.7.0/v0.7.0-help.png)

![MediaMill 0.7.0 codec picker](https://github.com/aaaleid/mediamill/releases/download/v0.7.0/v0.7.0-codec-picker.png)

The previous 0.6.0, 0.5.2, 0.5.1, 0.5.0, 0.4.0, 0.3.0, and 0.2.0 captures remain archived as
GitHub Release assets.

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

Hardware-free CI tests cover capability parsing, option parsing, and command
construction for software, NVENC/CUDA, VAAPI, QSV, AMF, VideoToolbox, and Vulkan.

External tools are located with `tools::on_path` before they are used. MediaMill is
fully local and makes no network requests.

Release checklist for screenshots: build the release binary from the release commit,
capture the main screen, the codec picker, and any changed control panel (such as the
encoder options) using synthetic demo media, upload the images as assets to the
GitHub Release for `vX.Y.Z` using names such as `vX.Y.Z-main.png`, and update the links
above to their release-asset URLs. Do not commit screenshot files. Keep old release
assets.

## License

MIT. See [LICENSE](LICENSE).

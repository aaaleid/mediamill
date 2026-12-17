//! Runtime support checks for image input and output formats.

use crate::capabilities::Capabilities;
use crate::config::ImageFormatKind;
use crate::tools::{avifenc_usable, capture_with_timeout, on_path};
use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormatSupport {
    pub read: bool,
    pub write: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatStatus {
    pub label: &'static str,
    pub available: bool,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageSupport {
    pub formats: BTreeMap<String, FormatSupport>,
    pub avif_input: bool,
    pub avif_output_avifenc: bool,
    pub avif_output_ffmpeg: bool,
    pub avifenc_broken: bool,
    pub magick_available: bool,
    pub magick_error: Option<String>,
}

const INPUT_FORMATS: &[(&str, &str)] = &[
    ("bmp", "BMP"),
    ("gif", "GIF"),
    ("heic", "HEIC"),
    ("heif", "HEIF"),
    ("jpeg", "JPEG"),
    ("jpg", "JPEG"),
    ("jxl", "JXL"),
    ("png", "PNG"),
    ("tif", "TIFF"),
    ("tiff", "TIFF"),
    ("webp", "WEBP"),
];

const INPUT_GROUPS: &[(&str, &[&str])] = &[
    ("AVIF", &["avif"]),
    ("BMP", &["bmp"]),
    ("GIF", &["gif"]),
    ("HEIC/HEIF", &["heic", "heif"]),
    ("JPEG/JPG", &["jpeg", "jpg"]),
    ("JPEG XL", &["jxl"]),
    ("PNG", &["png"]),
    ("TIFF/TIF", &["tif", "tiff"]),
    ("WebP", &["webp"]),
];

impl ImageSupport {
    pub fn fixture() -> Self {
        Self {
            formats: INPUT_FORMATS
                .iter()
                .map(|(extension, _)| {
                    (
                        (*extension).to_string(),
                        FormatSupport {
                            read: true,
                            write: true,
                        },
                    )
                })
                .collect(),
            avif_input: true,
            avif_output_avifenc: true,
            avif_output_ffmpeg: true,
            avifenc_broken: false,
            magick_available: true,
            magick_error: None,
        }
    }

    pub fn detect(capabilities: &Capabilities) -> Self {
        let mut support = Self {
            magick_available: on_path("magick"),
            ..Self::default()
        };
        if support.magick_available {
            match probe_magick_formats() {
                Ok(output) => {
                    let parsed = parse_magick_formats(&output);
                    for (extension, coder) in INPUT_FORMATS {
                        if let Some(format) = parsed.get(*coder) {
                            support.formats.insert((*extension).to_string(), *format);
                        }
                    }
                }
                Err(error) => support.magick_error = Some(error),
            }
        }

        support.avif_input = capabilities
            .codec_info("av1")
            .is_some_and(|codec| codec.decode);
        support.avif_output_ffmpeg = capabilities.encoder("libsvtav1").is_some();

        let avifenc_present = on_path("avifenc");
        let avifenc_runs = avifenc_present && avifenc_usable();
        support.avifenc_broken = avifenc_present && !avifenc_runs;
        support.avif_output_avifenc = avifenc_runs
            && support.magick_available
            && support.format("png").is_some_and(|format| format.write);
        support
    }

    fn format(&self, extension: &str) -> Option<&FormatSupport> {
        self.formats.get(extension)
    }

    pub fn input_supported(&self, extension: &str) -> bool {
        if extension.eq_ignore_ascii_case("avif") {
            return self.avif_input;
        }
        self.format(&extension.to_ascii_lowercase())
            .is_some_and(|format| format.read)
    }

    pub fn output_supported(&self, format: ImageFormatKind) -> bool {
        match format {
            ImageFormatKind::Avif => self.avif_output_avifenc || self.avif_output_ffmpeg,
            other => self
                .format(other.info().extension)
                .is_some_and(|support| support.write),
        }
    }

    pub fn input_hint(&self, extension: &str) -> Option<String> {
        if extension.eq_ignore_ascii_case("avif") {
            return (!self.avif_input)
                .then(|| "install an FFmpeg build with an AV1 decoder".to_string());
        }
        if self.input_supported(extension) {
            return None;
        }
        if !self.magick_available {
            return Some("install ImageMagick 7 (`magick`)".to_string());
        }
        if let Some(error) = &self.magick_error {
            return Some(format!("ImageMagick could not list its formats: {error}"));
        }
        Some(format!(
            "install {} for ImageMagick support",
            package_for(extension)
        ))
    }

    pub fn output_hint(&self, format: ImageFormatKind) -> Option<String> {
        if self.output_supported(format) {
            return None;
        }
        Some(match format {
            ImageFormatKind::Avif => {
                if self.avifenc_broken {
                    "avifenc is installed but cannot run; repair libavif or use an FFmpeg build with libsvtav1"
                        .to_string()
                } else {
                    "install libavif (`avifenc`) or an FFmpeg build with libsvtav1".to_string()
                }
            }
            ImageFormatKind::Webp => "install libwebp for ImageMagick WebP support".to_string(),
            ImageFormatKind::Jpeg => {
                "install libjpeg-turbo for ImageMagick JPEG support".to_string()
            }
            ImageFormatKind::Png => "install libpng for ImageMagick PNG support".to_string(),
        })
    }

    pub fn input_status(&self) -> Vec<FormatStatus> {
        INPUT_GROUPS
            .iter()
            .map(|(label, extensions)| {
                let available = extensions
                    .iter()
                    .all(|extension| self.input_supported(extension));
                let hint = if available {
                    None
                } else {
                    extensions
                        .iter()
                        .find_map(|extension| self.input_hint(extension))
                };
                FormatStatus {
                    label,
                    available,
                    hint,
                }
            })
            .collect()
    }

    pub fn output_status(&self) -> Vec<FormatStatus> {
        [
            (ImageFormatKind::Avif, "AVIF"),
            (ImageFormatKind::Webp, "WebP"),
            (ImageFormatKind::Jpeg, "JPEG"),
            (ImageFormatKind::Png, "PNG"),
        ]
        .into_iter()
        .map(|(format, label)| FormatStatus {
            label,
            available: self.output_supported(format),
            hint: self.output_hint(format),
        })
        .collect()
    }
}

fn package_for(extension: &str) -> &'static str {
    match extension.to_ascii_lowercase().as_str() {
        "heic" | "heif" => "libheif",
        "jxl" => "libjxl",
        "jpeg" | "jpg" => "libjpeg-turbo",
        "tif" | "tiff" => "libtiff",
        "webp" => "libwebp",
        "png" => "libpng",
        _ => "the matching ImageMagick format delegate",
    }
}

fn probe_magick_formats() -> Result<String, String> {
    let mut command = Command::new("magick");
    command.args(["-list", "format"]).env("LC_ALL", "C");
    let capture = capture_with_timeout(&mut command, Duration::from_secs(10))
        .map_err(|error| format!("could not run magick: {error}"))?;
    if capture.timed_out {
        return Err("magick timed out while listing image formats".to_string());
    }
    if !capture.success {
        return Err(format!(
            "magick could not list image formats (status {}): {}",
            capture
                .code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            capture.stderr.trim()
        ));
    }
    Ok(capture.stdout)
}

fn parse_magick_formats(output: &str) -> BTreeMap<String, FormatSupport> {
    let mut formats = BTreeMap::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(_module), Some(mode)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if mode.len() != 3
            || !(mode.starts_with('r') || mode.starts_with('-'))
            || !matches!(mode.chars().nth(1), Some('w' | '-'))
        {
            continue;
        }
        let name = name.trim_end_matches('*').to_ascii_uppercase();
        let mut chars = mode.chars();
        let read = chars.next() == Some('r');
        let write = chars.next() == Some('w');
        formats.insert(name, FormatSupport { read, write });
    }
    formats
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
   Format  Module    Mode  Description
-------------------------------------------------------------------------------
      BMP* BMP       rw-   Microsoft Windows bitmap image
      GIF* GIF       rw+   CompuServe graphics interchange format
     HEIC  HEIC      rw+   High Efficiency Image Format
     HEIF  HEIC      rw+   High Efficiency Image Format
     JPEG* JPEG      rw-   Joint Photographic Experts Group JFIF format
      JPG* JPEG      rw-   Joint Photographic Experts Group JFIF format
      JXL* JXL       rw+   JPEG XL
      PNG* PNG       rw-   Portable Network Graphics
     TIFF* TIFF      rw+   Tagged Image File Format
      TIF  TIFF      rw+   Tagged Image File Format
     WEBP* WEBP      rw+   WebP Image Format
";

    #[test]
    fn parses_formats_and_modes() {
        let formats = parse_magick_formats(SAMPLE);
        assert_eq!(
            formats.get("HEIC"),
            Some(&FormatSupport {
                read: true,
                write: true
            })
        );
        assert_eq!(
            formats.get("JPEG"),
            Some(&FormatSupport {
                read: true,
                write: true
            })
        );
        assert_eq!(
            formats.get("BMP"),
            Some(&FormatSupport {
                read: true,
                write: true
            })
        );
        assert!(!formats.contains_key("Format"));
    }

    #[test]
    fn reports_missing_format_hints() {
        let mut support = ImageSupport::fixture();
        support.formats.insert(
            "heic".to_string(),
            FormatSupport {
                read: false,
                write: false,
            },
        );
        assert!(!support.input_supported("heic"));
        assert!(support.input_hint("heic").unwrap().contains("libheif"));
        assert!(support.input_supported("bmp"));
        let heic = support
            .input_status()
            .into_iter()
            .find(|status| status.label == "HEIC/HEIF")
            .unwrap();
        assert!(!heic.available);
        assert!(heic.hint.unwrap().contains("libheif"));

        let mut output = ImageSupport::fixture();
        output.avif_output_avifenc = false;
        output.avif_output_ffmpeg = false;
        assert!(!output.output_supported(ImageFormatKind::Avif));
        assert!(
            output
                .output_hint(ImageFormatKind::Avif)
                .unwrap()
                .contains("libavif")
        );

        output.avif_output_ffmpeg = true;
        assert!(output.output_supported(ImageFormatKind::Avif));
        assert!(output.output_hint(ImageFormatKind::Avif).is_none());
    }
}

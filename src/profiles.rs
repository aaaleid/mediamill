//! Encoding profiles exposed by the browser UI.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoProfileKind {
    Av1Archive,
    Av1Compact,
    Hevc,
    H264,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoProfile {
    pub kind: VideoProfileKind,
    pub label: &'static str,
    pub description: &'static str,
    pub extension: &'static str,
    pub default_crf: u8,
    pub codec: &'static str,
    pub preset: &'static str,
    pub pixel_format: &'static str,
    pub extra_args: &'static [&'static str],
}

pub const VIDEO_PROFILES: [VideoProfile; 4] = [
    VideoProfile {
        kind: VideoProfileKind::Av1Archive,
        label: "AV1 Archive",
        description: "SVT-AV1, preset 6, CRF 24, 10-bit. Best quality per byte; \
            a good default for archiving.",
        extension: "mp4",
        default_crf: 24,
        codec: "libsvtav1",
        preset: "6",
        pixel_format: "yuv420p10le",
        extra_args: &["-svtav1-params", "tune=0"],
    },
    VideoProfile {
        kind: VideoProfileKind::Av1Compact,
        label: "AV1 Compact",
        description: "SVT-AV1, preset 8, CRF 30, 10-bit. Faster and smaller; \
            expect more smoothing in dark or noisy footage.",
        extension: "mp4",
        default_crf: 30,
        codec: "libsvtav1",
        preset: "8",
        pixel_format: "yuv420p10le",
        extra_args: &["-svtav1-params", "tune=0"],
    },
    VideoProfile {
        kind: VideoProfileKind::Hevc,
        label: "HEVC Broad",
        description: "x265, preset medium, CRF 21, 10-bit with the hvc1 tag. \
            More widely playable than AV1.",
        extension: "mp4",
        default_crf: 21,
        codec: "libx265",
        preset: "medium",
        pixel_format: "yuv420p10le",
        extra_args: &["-x265-params", "log-level=error", "-tag:v", "hvc1"],
    },
    VideoProfile {
        kind: VideoProfileKind::H264,
        label: "H.264 Broad",
        description: "x264, preset medium, CRF 20, 8-bit. Most compatible, \
            least efficient. Use it for older devices.",
        extension: "mp4",
        default_crf: 20,
        codec: "libx264",
        preset: "medium",
        pixel_format: "yuv420p",
        extra_args: &[],
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageProfileKind {
    Avif,
    Webp,
    Jpeg,
    Png,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageProfile {
    pub kind: ImageProfileKind,
    pub label: &'static str,
    pub description: &'static str,
    pub extension: &'static str,
    pub default_quality: u8,
    pub lossless: bool,
}

pub const IMAGE_PROFILES: [ImageProfile; 4] = [
    ImageProfile {
        kind: ImageProfileKind::Avif,
        label: "AVIF",
        description: "AVIF, quality 60. Usually the smallest. Alpha is kept when \
            avifenc is installed; otherwise FFmpeg writes an opaque image.",
        extension: "avif",
        default_quality: 60,
        lossless: false,
    },
    ImageProfile {
        kind: ImageProfileKind::Webp,
        label: "WebP",
        description: "WebP, quality 82. Excellent photo compression for the web; \
            transparency is preserved.",
        extension: "webp",
        default_quality: 82,
        lossless: false,
    },
    ImageProfile {
        kind: ImageProfileKind::Jpeg,
        label: "JPEG",
        description: "JPEG, quality 86. Universally supported; transparency is \
            flattened onto white.",
        extension: "jpg",
        default_quality: 86,
        lossless: false,
    },
    ImageProfile {
        kind: ImageProfileKind::Png,
        label: "PNG",
        description: "PNG, lossless with maximum compression. Quality is ignored; \
            best for graphics and screenshots.",
        extension: "png",
        default_quality: 90,
        lossless: true,
    },
];

impl VideoProfile {
    pub fn is_ten_bit(&self) -> bool {
        self.pixel_format.contains("10")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn video_profiles_are_distinct_and_have_valid_defaults() {
        let mut labels = HashSet::new();
        for p in VIDEO_PROFILES {
            assert!(labels.insert(p.label), "duplicate label {}", p.label);
            assert!(p.default_crf <= 51);
            assert!(!p.codec.is_empty());
            assert!(!p.extension.is_empty());
        }
        assert_eq!(VIDEO_PROFILES.len(), 4);
    }

    #[test]
    fn image_profiles_are_distinct_and_have_valid_defaults() {
        let mut labels = HashSet::new();
        for p in IMAGE_PROFILES {
            assert!(labels.insert(p.label), "duplicate label {}", p.label);
            assert!(p.default_quality <= 100);
            assert!(!p.extension.is_empty());
        }
        assert!(
            IMAGE_PROFILES
                .iter()
                .find(|p| p.kind == ImageProfileKind::Png)
                .unwrap()
                .lossless
        );
    }
}

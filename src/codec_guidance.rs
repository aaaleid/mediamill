//! Curated, human-facing codec guidance.
//!
//! Technical facts come from FFmpeg at runtime. This module only supplies the
//! short display names, common-use guidance, ordering, and a few plain-language
//! explanations for common encoder controls.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecGuidance {
    pub id: &'static str,
    pub name: &'static str,
    pub short_best_for: &'static str,
    pub best_for: &'static str,
}

pub const CODEC_GUIDANCE: [CodecGuidance; 8] = [
    CodecGuidance {
        id: "h264",
        name: "H.264 / AVC",
        short_best_for: "broad playback compatibility",
        best_for: "Broad playback compatibility on phones, browsers, TVs, and older devices.",
    },
    CodecGuidance {
        id: "hevc",
        name: "HEVC / H.265",
        short_best_for: "4K and Apple devices",
        best_for: "4K delivery and Apple ecosystems; playback support depends on the device.",
    },
    CodecGuidance {
        id: "av1",
        name: "AV1",
        short_best_for: "modern web and streaming",
        best_for: "Modern web and streaming; requires recent player or hardware support.",
    },
    CodecGuidance {
        id: "vp9",
        name: "VP9",
        short_best_for: "web video",
        best_for: "Web video.",
    },
    CodecGuidance {
        id: "mpeg2video",
        name: "MPEG-2",
        short_best_for: "legacy broadcast and DVD",
        best_for: "Legacy broadcast and DVD workflows.",
    },
    CodecGuidance {
        id: "prores",
        name: "ProRes",
        short_best_for: "editing and post-production",
        best_for: "Editing and post-production intermediates.",
    },
    CodecGuidance {
        id: "ffv1",
        name: "FFV1",
        short_best_for: "lossless archiving",
        best_for: "Lossless archiving.",
    },
    CodecGuidance {
        id: "mjpeg",
        name: "Motion JPEG",
        short_best_for: "cameras and capture",
        best_for: "Cameras and frame-accurate capture workflows.",
    },
];

pub fn for_codec(codec: &str) -> Option<&'static CodecGuidance> {
    CODEC_GUIDANCE.iter().find(|guidance| guidance.id == codec)
}

pub fn common_rank(codec: &str) -> Option<usize> {
    CODEC_GUIDANCE
        .iter()
        .position(|guidance| guidance.id == codec)
}

pub fn option_hint(name: &str) -> Option<&'static str> {
    match name {
        "crf" => Some(
            "Lower values generally produce larger files; the resulting bitrate and size depend on the source. There is no fixed compression ratio.",
        ),
        "cq" => Some(
            "NVENC quality target for VBR rate control; lower values generally produce larger files.",
        ),
        "qp" => Some("Lower quantization values generally produce larger files."),
        "rc" => Some("Selects how the encoder spends bits; choices are encoder-specific."),
        "preset" => Some(
            "An encoder-specific configuration preset; values are not comparable between encoders.",
        ),
        "tune" => Some("Fine-tunes encoder behavior; accepted values are encoder-specific."),
        "profile" => Some("Restricts the codec profile; accepted values are encoder-specific."),
        "level" => Some("Restricts the codec level; accepted values are encoder-specific."),
        "b" | "bitrate" => Some(
            "Target bits per second. Expected video size is approximately bitrate × duration ÷ 8; audio and container overhead are extra.",
        ),
        "maxrate" => Some("Upper target bitrate; units and behavior are encoder-specific."),
        "bufsize" => Some("Rate-control buffer size; units and behavior are encoder-specific."),
        "g" => Some("GOP length: the number of frames between keyframes."),
        "bf" => Some("Number of B-frames; the allowed range is encoder-specific."),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_guidance_is_ordered_and_unique() {
        let ids: Vec<&str> = CODEC_GUIDANCE.iter().map(|entry| entry.id).collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(ids.len(), unique.len());
        assert_eq!(common_rank("h264"), Some(0));
        assert_eq!(for_codec("ffv1").map(|entry| entry.name), Some("FFV1"));
        assert!(for_codec("a64_multi").is_none());
    }

    #[test]
    fn rate_control_hints_are_available_for_common_names() {
        assert!(option_hint("crf").is_some());
        assert!(option_hint("preset").is_some());
        assert!(option_hint("not-a-real-option").is_none());
    }
}

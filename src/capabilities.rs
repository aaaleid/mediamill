//! Runtime discovery of FFmpeg encoders, devices, filters, and containers.
//!
//! The catalog is intentionally derived from the installed FFmpeg build and the
//! host OS. No GPU model, vendor default, or per-machine choice is compiled in.

use crate::codec_guidance;
use crate::image_support::ImageSupport;
use crate::tools::capture_with_timeout;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Backend {
    Software,
    Nvenc,
    Vaapi,
    Qsv,
    Amf,
    VideoToolbox,
    Vulkan,
}

impl Backend {
    pub const HARDWARE: [Backend; 6] = [
        Backend::Nvenc,
        Backend::Vaapi,
        Backend::Qsv,
        Backend::Amf,
        Backend::VideoToolbox,
        Backend::Vulkan,
    ];

    pub fn is_hardware(self) -> bool {
        self != Backend::Software
    }

    pub fn label(self) -> &'static str {
        match self {
            Backend::Software => "software",
            Backend::Nvenc => "NVENC/CUDA",
            Backend::Vaapi => "VAAPI",
            Backend::Qsv => "QSV",
            Backend::Amf => "AMF",
            Backend::VideoToolbox => "VideoToolbox",
            Backend::Vulkan => "Vulkan",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Backend::Software => "software",
            Backend::Nvenc => "nvenc",
            Backend::Vaapi => "vaapi",
            Backend::Qsv => "qsv",
            Backend::Amf => "amf",
            Backend::VideoToolbox => "videotoolbox",
            Backend::Vulkan => "vulkan",
        }
    }

    pub fn hwaccel_name(self) -> Option<&'static str> {
        match self {
            Backend::Software => None,
            Backend::Nvenc => Some("cuda"),
            Backend::Vaapi => Some("vaapi"),
            Backend::Qsv => Some("qsv"),
            Backend::Amf => Some("amf"),
            Backend::VideoToolbox => Some("videotoolbox"),
            Backend::Vulkan => Some("vulkan"),
        }
    }

    pub fn from_encoder_name(name: &str) -> Self {
        if name.ends_with("_nvenc") {
            Backend::Nvenc
        } else if name.ends_with("_vaapi") {
            Backend::Vaapi
        } else if name.ends_with("_qsv") {
            Backend::Qsv
        } else if name.ends_with("_amf") {
            Backend::Amf
        } else if name.ends_with("_videotoolbox") {
            Backend::VideoToolbox
        } else if name.ends_with("_vulkan") {
            Backend::Vulkan
        } else {
            Backend::Software
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineDevice {
    pub backend: Backend,
    pub id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct EncoderEntry {
    pub name: String,
    pub codec: String,
    pub description: String,
    pub backend: Backend,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodecInfo {
    pub id: String,
    pub long_name: Option<String>,
    pub decode: bool,
    pub encode: bool,
    pub video: bool,
    pub intra_only: bool,
    pub lossy: bool,
    pub lossless: bool,
}

#[derive(Clone, Debug)]
pub struct OptionChoice {
    pub name: String,
    pub value: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct EncoderOption {
    pub name: String,
    pub type_name: String,
    pub flags: String,
    pub description: String,
    pub default: Option<String>,
    pub range: Option<(f64, f64)>,
    pub choices: Vec<OptionChoice>,
}

#[derive(Clone, Debug, Default)]
pub struct EncoderDetails {
    pub pixel_formats: Vec<String>,
    pub hardware_device_types: Vec<String>,
    pub options: Vec<EncoderOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerInfo {
    pub muxer: String,
    pub extension: String,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub encoders: Vec<EncoderEntry>,
    pub audio_encoders: BTreeSet<String>,
    pub codec_catalog: BTreeMap<String, CodecInfo>,
    pub audio_decoders: BTreeSet<String>,
    pub hwaccels: Vec<String>,
    pub filters: BTreeSet<String>,
    pub devices: Vec<PipelineDevice>,
    pub containers: Vec<ContainerInfo>,
    pub image_support: ImageSupport,
    pub warnings: Vec<String>,
}

const CONTAINER_TABLE: &[(&str, &str, &str)] = &[
    ("mp4", "mp4", "MP4"),
    ("mov", "mov", "QuickTime"),
    ("matroska", "mkv", "Matroska"),
    ("webm", "webm", "WebM"),
    ("avi", "avi", "AVI"),
    ("mpegts", "ts", "MPEG-TS"),
    ("flv", "flv", "FLV"),
    ("ogg", "ogv", "Ogg"),
    ("3gp", "3gp", "3GP"),
];

impl Capabilities {
    pub fn load() -> Self {
        let mut capabilities = Self::default();

        match run_ffmpeg(&["-encoders"]) {
            Ok(output) => {
                capabilities.audio_encoders = parse_audio_encoders(&output);
                capabilities.encoders = parse_encoders(&output);
            }
            Err(err) => capabilities.warnings.push(err),
        }
        match run_ffmpeg(&["-codecs"]) {
            Ok(output) => {
                capabilities.audio_decoders = parse_audio_decoders(&output);
                capabilities.codec_catalog = parse_codec_catalog(&output);
            }
            Err(err) => capabilities.warnings.push(err),
        }
        match run_ffmpeg(&["-hwaccels"]) {
            Ok(output) => capabilities.hwaccels = parse_hwaccels(&output),
            Err(err) => capabilities.warnings.push(err),
        }
        match run_ffmpeg(&["-filters"]) {
            Ok(output) => capabilities.filters = parse_filters(&output),
            Err(err) => capabilities.warnings.push(err),
        }

        let available_muxers = match run_ffmpeg(&["-formats"]) {
            Ok(output) => parse_available_muxers(&output),
            Err(err) => {
                capabilities.warnings.push(err);
                BTreeSet::new()
            }
        };
        capabilities.containers = CONTAINER_TABLE
            .iter()
            .filter(|(muxer, _, _)| available_muxers.contains(*muxer))
            .map(|(muxer, extension, label)| ContainerInfo {
                muxer: (*muxer).to_string(),
                extension: (*extension).to_string(),
                label: (*label).to_string(),
            })
            .collect();

        capabilities.devices = discover_devices(&capabilities.active_backends());
        let image_support = ImageSupport::detect(&capabilities);
        capabilities.image_support = image_support;
        capabilities
    }

    pub fn active_backends(&self) -> BTreeSet<Backend> {
        let mut backends = BTreeSet::new();
        for encoder in &self.encoders {
            if encoder.backend.is_hardware() {
                backends.insert(encoder.backend);
            }
        }
        for hwaccel in &self.hwaccels {
            if let Some(backend) = backend_from_hwaccel(hwaccel) {
                backends.insert(backend);
            }
        }
        backends
    }

    pub fn codecs(&self) -> Vec<String> {
        let mut codecs: Vec<String> = self
            .encoders
            .iter()
            .map(|encoder| encoder.codec.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        codecs.sort_by(|left, right| {
            codec_label(left)
                .to_lowercase()
                .cmp(&codec_label(right).to_lowercase())
        });
        codecs
    }

    pub fn codec_info(&self, codec: &str) -> Option<&CodecInfo> {
        self.codec_catalog.get(codec)
    }

    pub fn audio_decodable(&self, codec: &str) -> bool {
        self.audio_decoders.contains(codec)
    }

    pub fn audio_encoder_available(&self, encoder: &str) -> bool {
        self.audio_encoders.contains(encoder)
    }

    pub fn video_decodable(&self, codec: &str) -> bool {
        self.codec_info(codec)
            .is_some_and(|codec| codec.decode && codec.video)
    }

    pub fn encoder(&self, name: &str) -> Option<&EncoderEntry> {
        self.encoders.iter().find(|encoder| encoder.name == name)
    }

    pub fn encoders_for_codec(&self, codec: &str) -> Vec<&EncoderEntry> {
        self.encoders
            .iter()
            .filter(|encoder| encoder.codec == codec)
            .collect()
    }

    pub fn devices_for_backend(&self, backend: Backend) -> Vec<&PipelineDevice> {
        self.devices
            .iter()
            .filter(|device| device.backend == backend)
            .collect()
    }

    pub fn device(&self, backend: Backend, id: &str) -> Option<&PipelineDevice> {
        self.devices
            .iter()
            .find(|device| device.backend == backend && device.id == id)
    }

    pub fn container(&self, muxer: &str) -> Option<&ContainerInfo> {
        self.containers
            .iter()
            .find(|container| container.muxer == muxer)
    }

    pub fn has_hwaccel(&self, name: &str) -> bool {
        self.hwaccels.iter().any(|hwaccel| hwaccel == name)
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        let mut filters = BTreeSet::new();
        filters.insert("scale_cuda".to_string());
        filters.insert("scale_vaapi".to_string());
        filters.insert("scale_qsv".to_string());
        filters.insert("scale".to_string());
        Self {
            encoders: vec![
                EncoderEntry {
                    name: "libsvtav1".to_string(),
                    codec: "av1".to_string(),
                    description: "AV1 (SVT)".to_string(),
                    backend: Backend::Software,
                },
                EncoderEntry {
                    name: "av1_nvenc".to_string(),
                    codec: "av1".to_string(),
                    description: "AV1 (NVENC)".to_string(),
                    backend: Backend::Nvenc,
                },
                EncoderEntry {
                    name: "libx264".to_string(),
                    codec: "h264".to_string(),
                    description: "H.264 (libx264)".to_string(),
                    backend: Backend::Software,
                },
                EncoderEntry {
                    name: "h264_nvenc".to_string(),
                    codec: "h264".to_string(),
                    description: "H.264 (NVENC)".to_string(),
                    backend: Backend::Nvenc,
                },
                EncoderEntry {
                    name: "h264_qsv".to_string(),
                    codec: "h264".to_string(),
                    description: "H.264 (QSV)".to_string(),
                    backend: Backend::Qsv,
                },
                EncoderEntry {
                    name: "libvpx".to_string(),
                    codec: "vp8".to_string(),
                    description: "libvpx VP8".to_string(),
                    backend: Backend::Software,
                },
            ],
            audio_encoders: BTreeSet::from(["aac".to_string(), "libopus".to_string()]),
            codec_catalog: BTreeMap::from([
                (
                    "av1".to_string(),
                    CodecInfo {
                        id: "av1".to_string(),
                        long_name: Some("Alliance for Open Media AV1".to_string()),
                        decode: true,
                        encode: true,
                        video: true,
                        intra_only: false,
                        lossy: true,
                        lossless: true,
                    },
                ),
                (
                    "h264".to_string(),
                    CodecInfo {
                        id: "h264".to_string(),
                        long_name: Some("H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10".to_string()),
                        decode: true,
                        encode: true,
                        video: true,
                        intra_only: false,
                        lossy: true,
                        lossless: true,
                    },
                ),
                (
                    "vp8".to_string(),
                    CodecInfo {
                        id: "vp8".to_string(),
                        long_name: Some("Google VP8".to_string()),
                        decode: true,
                        encode: true,
                        video: true,
                        intra_only: false,
                        lossy: true,
                        lossless: false,
                    },
                ),
            ]),
            audio_decoders: BTreeSet::from([
                "aac".to_string(),
                "ac3".to_string(),
                "dca".to_string(),
                "dts".to_string(),
                "eac3".to_string(),
                "flac".to_string(),
                "mp3".to_string(),
                "opus".to_string(),
                "pcm_s16le".to_string(),
                "vorbis".to_string(),
            ]),
            hwaccels: vec!["cuda".to_string(), "vaapi".to_string(), "qsv".to_string()],
            filters,
            devices: vec![
                PipelineDevice {
                    backend: Backend::Nvenc,
                    id: "0".to_string(),
                    label: "GPU 0".to_string(),
                    detail: "Test NVIDIA device".to_string(),
                },
                PipelineDevice {
                    backend: Backend::Qsv,
                    id: "system".to_string(),
                    label: "QSV system default".to_string(),
                    detail: "system default".to_string(),
                },
            ],
            containers: CONTAINER_TABLE
                .iter()
                .filter(|(muxer, _, _)| {
                    matches!(*muxer, "mp4" | "mov" | "matroska" | "webm" | "ogg")
                })
                .map(|(muxer, extension, label)| ContainerInfo {
                    muxer: (*muxer).to_string(),
                    extension: (*extension).to_string(),
                    label: (*label).to_string(),
                })
                .collect(),
            image_support: ImageSupport::fixture(),
            warnings: Vec::new(),
        }
    }

    pub fn load_encoder_details(&self, name: &str) -> Result<EncoderDetails, String> {
        let output = run_ffmpeg(&["-h", &format!("encoder={name}")])?;
        Ok(parse_encoder_details(&output))
    }
}

pub fn codec_label(codec: &str) -> String {
    if let Some(guidance) = codec_guidance::for_codec(codec) {
        return guidance.name.to_string();
    }
    match codec {
        "av1" => "AV1".to_string(),
        "hevc" => "HEVC".to_string(),
        "h264" => "H.264".to_string(),
        "h265" => "H.265".to_string(),
        "vp8" => "VP8".to_string(),
        "vp9" => "VP9".to_string(),
        "mpeg2video" => "MPEG-2".to_string(),
        "mpeg4" => "MPEG-4".to_string(),
        "prores" => "ProRes".to_string(),
        "vvc" => "VVC".to_string(),
        other => other.to_string(),
    }
}

pub fn container_for_extension<'a>(
    containers: &'a [ContainerInfo],
    extension: &str,
) -> Option<&'a ContainerInfo> {
    containers
        .iter()
        .find(|container| container.extension == extension)
}

fn run_ffmpeg(arguments: &[&str]) -> Result<String, String> {
    let mut command = Command::new("ffmpeg");
    command.arg("-hide_banner").args(arguments);
    let capture = capture_with_timeout(&mut command, Duration::from_secs(10))
        .map_err(|err| format!("could not run ffmpeg: {err}"))?;
    if capture.timed_out {
        return Err(format!(
            "ffmpeg timed out while running {}",
            arguments.join(" ")
        ));
    }
    let output = if capture.stdout.trim().is_empty() {
        capture.stderr
    } else {
        capture.stdout
    };
    if !capture.success && output.trim().is_empty() {
        return Err(format!(
            "ffmpeg could not report {} (status {})",
            arguments.join(" "),
            capture
                .code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ));
    }
    Ok(output)
}

fn parse_encoders(output: &str) -> Vec<EncoderEntry> {
    let mut encoders = Vec::new();
    let mut in_list = false;

    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }
        let line = line.trim_start();
        let Some(flags) = line.split_whitespace().next() else {
            continue;
        };
        if !flags.starts_with('V') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let _flags = parts.next();
        let Some(name) = parts.next() else {
            continue;
        };
        let description = parts.collect::<Vec<_>>().join(" ");
        let Some(codec) = codec_from_description(&description) else {
            continue;
        };
        encoders.push(EncoderEntry {
            name: name.to_string(),
            codec: codec.to_string(),
            description: description
                .split("(codec ")
                .next()
                .unwrap_or(&description)
                .trim()
                .to_string(),
            backend: Backend::from_encoder_name(name),
        });
    }

    encoders
}

fn parse_audio_encoders(output: &str) -> BTreeSet<String> {
    let mut encoders = BTreeSet::new();
    let mut in_list = false;

    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }
        let line = line.trim_start();
        let Some(flags) = line.split_whitespace().next() else {
            continue;
        };
        if !flags.starts_with('A') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let _flags = parts.next();
        if let Some(name) = parts.next() {
            encoders.insert(name.to_string());
        }
    }
    encoders
}

fn codec_from_description(description: &str) -> Option<&str> {
    let (_, rest) = description.rsplit_once("(codec ")?;
    rest.split_once(')').map(|(codec, _)| codec.trim())
}

struct CodecFlags {
    decode: bool,
    encode: bool,
    video: bool,
    audio: bool,
    intra_only: bool,
    lossy: bool,
    lossless: bool,
}

fn parse_codec_flags(flags: &str) -> Option<CodecFlags> {
    let chars: Vec<char> = flags.chars().collect();
    if chars.len() < 6 {
        return None;
    }
    Some(CodecFlags {
        decode: chars[0] == 'D',
        encode: chars[1] == 'E',
        video: chars[2] == 'V',
        audio: chars[2] == 'A',
        intra_only: chars[3] == 'I',
        lossy: chars[4] == 'L',
        lossless: chars[5] == 'S',
    })
}

fn parse_audio_decoders(output: &str) -> BTreeSet<String> {
    let mut decoders = BTreeSet::new();
    let mut in_list = false;

    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }

        let line = line.trim_start();
        let Some((flags, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(flags) = parse_codec_flags(flags) else {
            continue;
        };
        if !flags.decode || !flags.audio {
            continue;
        }
        if let Some(id) = rest.split_whitespace().next() {
            decoders.insert(id.to_string());
        }
    }
    decoders
}

fn strip_codec_lists(description: &str) -> String {
    let mut value = description;
    for marker in [" (decoders:", " (encoders:"] {
        if let Some(index) = value.find(marker) {
            value = &value[..index];
        }
    }
    value.trim().to_string()
}

fn parse_codec_catalog(output: &str) -> BTreeMap<String, CodecInfo> {
    let mut catalog = BTreeMap::new();
    let mut in_list = false;

    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }

        let line = line.trim_start();
        let Some((flags, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(flags) = parse_codec_flags(flags) else {
            continue;
        };
        if !flags.video {
            continue;
        }

        let rest = rest.trim_start();
        if rest.is_empty() {
            continue;
        }
        let (id, description) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let description = description.trim_start();
        let long_name = strip_codec_lists(description);
        catalog.insert(
            id.to_string(),
            CodecInfo {
                id: id.to_string(),
                long_name: (!long_name.is_empty()).then_some(long_name),
                decode: flags.decode,
                encode: flags.encode,
                video: flags.video,
                intra_only: flags.intra_only,
                lossy: flags.lossy,
                lossless: flags.lossless,
            },
        );
    }

    catalog
}

fn parse_hwaccels(output: &str) -> Vec<String> {
    let mut hwaccels = Vec::new();
    let mut active = false;
    for line in output.lines() {
        if line.contains("Hardware acceleration methods:") {
            active = true;
            continue;
        }
        if active {
            let value = line.trim();
            if !value.is_empty() {
                hwaccels.push(value.to_string());
            }
        }
    }
    hwaccels
}

fn parse_filters(output: &str) -> BTreeSet<String> {
    let mut filters = BTreeSet::new();
    let mut in_list = false;
    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }
        let mut parts = line.split_whitespace();
        let flags = parts.next().unwrap_or_default();
        if flags.len() != 2 {
            continue;
        }
        if let Some(name) = parts.next() {
            filters.insert(name.to_string());
        }
    }
    filters
}

fn is_list_separator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 3 && trimmed.chars().all(|character| character == '-')
}

fn parse_available_muxers(output: &str) -> BTreeSet<String> {
    let mut muxers = BTreeSet::new();
    let mut in_list = false;
    for line in output.lines() {
        if !in_list {
            if is_list_separator(line) {
                in_list = true;
            }
            continue;
        }
        let Some(flags) = line.split_whitespace().next() else {
            continue;
        };
        if !flags.contains('E') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let _flags = parts.next();
        let Some(names) = parts.next() else {
            continue;
        };
        for name in names.split(',') {
            muxers.insert(name.to_string());
        }
    }
    muxers
}

fn parse_encoder_details(output: &str) -> EncoderDetails {
    let mut details = EncoderDetails::default();
    let option_regex = option_regex();
    let choice_regex = choice_regex();
    let range_regex = range_regex();
    let default_regex = default_regex();

    let mut current_option: Option<EncoderOption> = None;
    let mut in_options = false;

    for line in output.lines() {
        if !in_options {
            if let Some(value) = line.strip_prefix("    Supported hardware devices:") {
                details.hardware_device_types =
                    value.split_whitespace().map(ToOwned::to_owned).collect();
            } else if let Some(value) = line.strip_prefix("    Supported pixel formats:") {
                details.pixel_formats = value.split_whitespace().map(ToOwned::to_owned).collect();
            } else if line.contains("AVOptions:") {
                in_options = true;
            }
            continue;
        }

        if let Some(captures) = option_regex.captures(line) {
            if let Some(previous) = current_option.take() {
                details.options.push(previous);
            }
            let name = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
            if matches!(name, "gpu" | "allow_sw" | "require_sw") {
                // Device selection and hardware fallback policy are handled by
                // the backend adapter, not by arbitrary encoder options.
                current_option = None;
                continue;
            }
            let type_name = captures.get(2).map(|m| m.as_str()).unwrap_or_default();
            let flags = captures.get(3).map(|m| m.as_str()).unwrap_or_default();
            let mut description = captures
                .get(4)
                .map(|m| m.as_str())
                .unwrap_or_default()
                .to_string();
            let mut range = None;
            if let Some(range_capture) = range_regex.captures(&description) {
                if let (Some(min), Some(max)) = (
                    range_capture
                        .get(1)
                        .and_then(|m| m.as_str().parse::<f64>().ok()),
                    range_capture
                        .get(2)
                        .and_then(|m| m.as_str().parse::<f64>().ok()),
                ) {
                    range = Some((min, max));
                }
            }
            let default = default_regex
                .captures(&description)
                .and_then(|capture| capture.get(1))
                .map(|m| m.as_str().trim().to_string());
            description = range_regex.replace_all(&description, "").trim().to_string();
            description = default_regex
                .replace_all(&description, "")
                .trim()
                .to_string();
            current_option = Some(EncoderOption {
                name: name.to_string(),
                type_name: type_name.to_string(),
                flags: flags.to_string(),
                description,
                default,
                range,
                choices: Vec::new(),
            });
            continue;
        }

        if let Some(option) = current_option.as_mut() {
            if let Some(captures) = choice_regex.captures(line) {
                let name = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
                let value = captures.get(2).map(|m| m.as_str()).unwrap_or_default();
                let description = captures
                    .get(4)
                    .map(|m| m.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if !name.is_empty() && !value.is_empty() {
                    option.choices.push(OptionChoice {
                        name: name.to_string(),
                        value: value.to_string(),
                        description,
                    });
                }
            }
        }
    }

    if let Some(option) = current_option {
        details.options.push(option);
    }

    details
}

fn option_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^\s{2}-([A-Za-z0-9_.-]+)\s+<([^>]+)>\s+(\S+)\s+(.*)$")
            .expect("valid option regex")
    })
}

fn choice_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^\s{5}(\S+)\s+(\S+)\s+([A-Z.]+)\s+(.*)$").expect("valid choice regex")
    })
}

fn range_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"\(from ([^ ]+) to ([^)]+)\)").expect("valid range regex"))
}

fn default_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"\(default ([^)]+)\)").expect("valid default regex"))
}

fn backend_from_hwaccel(name: &str) -> Option<Backend> {
    match name {
        "cuda" => Some(Backend::Nvenc),
        "vaapi" => Some(Backend::Vaapi),
        "qsv" => Some(Backend::Qsv),
        "amf" => Some(Backend::Amf),
        "videotoolbox" => Some(Backend::VideoToolbox),
        "vulkan" => Some(Backend::Vulkan),
        _ => None,
    }
}

fn discover_devices(backends: &BTreeSet<Backend>) -> Vec<PipelineDevice> {
    let mut devices = Vec::new();
    for backend in backends {
        match backend {
            Backend::Nvenc => devices.extend(nvidia_devices()),
            Backend::Vaapi => devices.extend(vaapi_devices()),
            Backend::Qsv => {
                devices.extend(qsv_devices());
            }
            Backend::Amf => devices.push(system_device(*backend, "AMF", "system selected")),
            Backend::VideoToolbox => {
                devices.push(system_device(*backend, "VideoToolbox", "system selected"))
            }
            Backend::Vulkan => devices.push(system_device(*backend, "Vulkan", "system selected")),
            Backend::Software => {}
        }
    }
    devices
}

fn nvidia_devices() -> Vec<PipelineDevice> {
    let mut devices = Vec::new();
    let directory = Path::new("/proc/driver/nvidia/gpus");
    if let Ok(entries) = fs::read_dir(directory) {
        let mut parsed: Vec<(u32, String, String)> = Vec::new();
        for entry in entries.flatten() {
            let Ok(information) = fs::read_to_string(entry.path().join("information")) else {
                continue;
            };
            let model = information
                .lines()
                .find_map(|line| line.strip_prefix("Model:"))
                .map(|value| value.trim().to_string())
                .unwrap_or_else(|| "NVIDIA GPU".to_string());
            let minor = information
                .lines()
                .find_map(|line| line.strip_prefix("Device Minor:"))
                .and_then(|value| value.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let pci = entry.file_name().to_string_lossy().into_owned();
            parsed.push((minor, model, pci));
        }
        parsed.sort_by_key(|(minor, _, _)| *minor);
        for (minor, model, pci) in parsed {
            devices.push(PipelineDevice {
                backend: Backend::Nvenc,
                id: minor.to_string(),
                label: format!("NVIDIA {model}"),
                detail: format!("device {minor} · {pci}"),
            });
        }
    }

    if devices.is_empty() {
        devices.push(system_device(Backend::Nvenc, "NVENC", "system default"));
    }
    devices
}

fn vaapi_devices() -> Vec<PipelineDevice> {
    let mut devices = Vec::new();
    if let Ok(entries) = fs::read_dir("/dev/dri") {
        let mut nodes: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("renderD"))
            })
            .collect();
        nodes.sort();
        for node in nodes {
            let name = node
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("render node")
                .to_string();
            let pci = fs::read_link(format!("/sys/class/drm/{name}/device"))
                .ok()
                .and_then(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            devices.push(PipelineDevice {
                backend: Backend::Vaapi,
                id: node.to_string_lossy().into_owned(),
                label: format!("VAAPI {name}"),
                detail: if pci.is_empty() {
                    node.to_string_lossy().into_owned()
                } else {
                    format!("{pci} · {}", node.to_string_lossy())
                },
            });
        }
    }
    if devices.is_empty() {
        devices.push(system_device(Backend::Vaapi, "VAAPI", "system default"));
    }
    devices
}

fn qsv_devices() -> Vec<PipelineDevice> {
    let mut devices = Vec::new();
    if let Ok(entries) = fs::read_dir("/dev/dri") {
        let mut nodes: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    return false;
                };
                if !name.starts_with("renderD") {
                    return false;
                }
                let vendor_path = format!("/sys/class/drm/{name}/device/vendor");
                fs::read_to_string(vendor_path)
                    .map(|vendor| vendor.trim().eq_ignore_ascii_case("0x8086"))
                    .unwrap_or(false)
            })
            .collect();
        nodes.sort();
        for node in nodes {
            devices.push(PipelineDevice {
                backend: Backend::Qsv,
                id: node.to_string_lossy().into_owned(),
                label: format!(
                    "QSV {}",
                    node.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("device")
                ),
                detail: node.to_string_lossy().into_owned(),
            });
        }
    }
    if devices.is_empty() {
        devices.push(system_device(Backend::Qsv, "QSV", "system default"));
    }
    devices
}

fn system_device(backend: Backend, label: &str, detail: &str) -> PipelineDevice {
    PipelineDevice {
        backend,
        id: "system".to_string(),
        label: format!("{label} system default"),
        detail: detail.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODERS: &str = r#"
Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 .F.... = Frame-level multithreading
 ..S... = Slice-level multithreading
 ...X.. = Codec is experimental
 ....B. = Supports draw_horiz_band
 .....D = Supports direct rendering method 1
 ------
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D hevc_vaapi           H.265/HEVC (VAAPI) (codec hevc)
 A....D aac                  AAC (Advanced Audio Coding)
"#;

    const DETAILS: &str = r#"
Encoder hevc_vaapi [H.265/HEVC (VAAPI)]:
    General capabilities: dr1 delay hardware reorderedopaque
    Supported hardware devices: vaapi
    Supported pixel formats: vaapi
hevc_vaapi AVOptions:
  -rc_mode           <int>        E..V....... Set rate control mode (from 0 to 6) (default auto)
     auto            0            E..V....... Choose mode automatically
     CQP             1            E..V....... Constant-quality
  -qp                <int>        E..V....... Constant QP (from 0 to 52) (default 0)
  -gpu               <int>        E..V....... Selects which GPU (from 0 to 4) (default 0)
  -allow_sw          <boolean>    E..V....... Allow software fallback (default auto)
  -require_sw        <boolean>    E..V....... Require software encoding (default false)

Exiting with exit code 0
"#;

    const CODECS: &str = r#"
Codecs:
 D..... = Decoding supported
 .E.... = Encoding supported
 ..V... = Video codec
 ..A... = Audio codec
 ..S... = Subtitle codec
 ...I.. = Intra frame-only codec
 ....L. = Lossy compression
 .....S = Lossless compression
 -------
 DEV.LS av1  Alliance for Open Media AV1 (decoders: libdav1d libaom-av1 av1) (encoders: libaom-av1 librav1e libsvtav1 av1_nvenc)
 .EVIL. a64_multi Multicolor charset for Commodore 64 (encoders: a64multi)
 DEV..S ffv1 FFmpeg video codec #1 (encoders: ffv1 ffv1_vulkan)
 DEV.L. nodesc
 DEA.L. aac AAC (Advanced Audio Coding) (decoders: aac) (encoders: aac)
 ..A.L. apple_apac Apple Positional Audio Codec
 DEA.L. dts DCA (DTS Coherent Acoustics) (decoders: dca) (encoders: dca)
"#;

    #[test]
    fn parses_video_encoders_and_backends() {
        let encoders = parse_encoders(ENCODERS);
        assert_eq!(encoders.len(), 3);
        let libx264 = encoders
            .iter()
            .find(|encoder| encoder.name == "libx264")
            .unwrap();
        assert_eq!(libx264.codec, "h264");
        assert_eq!(libx264.backend, Backend::Software);
        assert!(libx264.description.contains("H.264"));
        let nvenc = encoders
            .iter()
            .find(|encoder| encoder.name == "av1_nvenc")
            .unwrap();
        assert_eq!(nvenc.codec, "av1");
        assert_eq!(nvenc.backend, Backend::Nvenc);
    }

    #[test]
    fn parses_audio_encoder_names() {
        let encoders = parse_audio_encoders(ENCODERS);
        assert!(encoders.contains("aac"));
        assert!(!encoders.contains("libx264"));
    }

    #[test]
    fn parses_encoder_details_options_and_choices() {
        let details = parse_encoder_details(DETAILS);
        assert_eq!(details.pixel_formats, vec!["vaapi"]);
        assert_eq!(details.hardware_device_types, vec!["vaapi"]);
        let rc = details
            .options
            .iter()
            .find(|option| option.name == "rc_mode")
            .unwrap();
        assert_eq!(rc.default.as_deref(), Some("auto"));
        assert_eq!(rc.range, Some((0.0, 6.0)));
        assert_eq!(rc.choices.len(), 2);
        assert_eq!(rc.choices[1].name, "CQP");
        assert!(details.options.iter().all(|option| option.name != "gpu"));
        assert!(
            details
                .options
                .iter()
                .all(|option| option.name != "allow_sw" && option.name != "require_sw")
        );
    }

    #[test]
    fn parses_codec_catalog_flags_names_and_skips_audio() {
        let catalog = parse_codec_catalog(CODECS);
        assert_eq!(catalog.len(), 4);
        let av1 = catalog.get("av1").unwrap();
        assert_eq!(
            av1.long_name.as_deref(),
            Some("Alliance for Open Media AV1")
        );
        assert!(av1.encode && av1.decode && av1.video);
        assert!(av1.lossy && av1.lossless);
        assert!(!av1.intra_only);

        let a64 = catalog.get("a64_multi").unwrap();
        assert!(!a64.decode && a64.encode);
        assert!(a64.intra_only && a64.lossy && !a64.lossless);

        let ffv1 = catalog.get("ffv1").unwrap();
        assert_eq!(ffv1.long_name.as_deref(), Some("FFmpeg video codec #1"));
        assert!(ffv1.lossless && !ffv1.lossy);
        assert_eq!(
            catalog
                .get("nodesc")
                .and_then(|codec| codec.long_name.as_deref()),
            None
        );
        assert!(!catalog.contains_key("aac"));
    }

    #[test]
    fn parses_audio_decoder_capabilities() {
        let decoders = parse_audio_decoders(CODECS);
        assert!(decoders.contains("aac"));
        assert!(decoders.contains("dts"));
        assert!(!decoders.contains("apple_apac"));
        assert!(!decoders.contains("av1"));
    }

    #[test]
    fn parses_hwaccels_filters_and_muxers() {
        let hwaccels = parse_hwaccels("Hardware acceleration methods:\ncuda\nvaapi\n\n");
        assert_eq!(hwaccels, vec!["cuda", "vaapi"]);
        let filters = parse_filters(
            "Filters:\n  ------\n .. hwupload V->V Upload\n .. scale_cuda V->V Scale\n",
        );
        assert!(filters.contains("scale_cuda"));
        let muxers = parse_available_muxers("Formats:\n  ---\n D  mp4\n  E  matroska\n  E  webm\n");
        assert!(muxers.contains("matroska"));
        assert!(muxers.contains("webm"));
        assert!(!muxers.contains("mp4"));
    }

    #[test]
    fn backend_names_are_derived_from_ffmpeg_encoder_families() {
        assert_eq!(Backend::from_encoder_name("hevc_nvenc"), Backend::Nvenc);
        assert_eq!(Backend::from_encoder_name("av1_vaapi"), Backend::Vaapi);
        assert_eq!(Backend::from_encoder_name("h264_qsv"), Backend::Qsv);
        assert_eq!(Backend::from_encoder_name("h264_amf"), Backend::Amf);
        assert_eq!(
            Backend::from_encoder_name("hevc_videotoolbox"),
            Backend::VideoToolbox
        );
        assert_eq!(Backend::from_encoder_name("av1_vulkan"), Backend::Vulkan);
        assert_eq!(Backend::from_encoder_name("libsvtav1"), Backend::Software);
    }
}

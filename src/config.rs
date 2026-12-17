//! Encoding configuration selected by the user.

use crate::capabilities::{Backend, Capabilities, PipelineDevice};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_OUTPUT_DIR: &str = "mediamill-output";
pub const MIN_IMAGE_QUALITY: u8 = 1;
pub const MAX_IMAGE_QUALITY: u8 = 100;

pub const EDGE_OPTIONS: [Option<u32>; 6] = [
    None,
    Some(2160),
    Some(1440),
    Some(1080),
    Some(720),
    Some(480),
];

pub fn edge_label(edge: Option<u32>) -> String {
    match edge {
        None => "Original".to_string(),
        Some(value) => format!("{value} px long edge"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioMode {
    Auto,
    Aac256,
    Opus160,
    Mute,
}

pub const AUDIO_MODES: [AudioMode; 4] = [
    AudioMode::Auto,
    AudioMode::Aac256,
    AudioMode::Opus160,
    AudioMode::Mute,
];

impl AudioMode {
    pub fn label(self) -> &'static str {
        match self {
            AudioMode::Auto => "Auto",
            AudioMode::Aac256 => "AAC 256k",
            AudioMode::Opus160 => "Opus 160k",
            AudioMode::Mute => "Mute",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            AudioMode::Auto => {
                "Use the container's supported audio: copy AAC where AAC is allowed, otherwise encode Opus 160k or AAC 256k as needed."
            }
            AudioMode::Aac256 => "Always re-encode audio as AAC 256k.",
            AudioMode::Opus160 => "Always re-encode audio as Opus 160k.",
            AudioMode::Mute => "Drop audio from video outputs.",
        }
    }

    pub fn supported_in_container(self, container: &str) -> bool {
        match self {
            AudioMode::Auto | AudioMode::Mute => true,
            AudioMode::Aac256 => !matches!(container, "webm" | "ogg"),
            AudioMode::Opus160 => matches!(container, "mp4" | "mov" | "matroska" | "webm" | "ogg"),
        }
    }

    pub fn required_encoder(self) -> Option<&'static str> {
        match self {
            AudioMode::Auto | AudioMode::Mute => None,
            AudioMode::Aac256 => Some("aac"),
            AudioMode::Opus160 => Some("libopus"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormatKind {
    Avif,
    Webp,
    Jpeg,
    Png,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageFormatInfo {
    pub kind: ImageFormatKind,
    pub label: &'static str,
    pub extension: &'static str,
    pub default_quality: u8,
    pub lossless: bool,
}

pub const IMAGE_FORMATS: [ImageFormatInfo; 4] = [
    ImageFormatInfo {
        kind: ImageFormatKind::Avif,
        label: "AVIF",
        extension: "avif",
        default_quality: 60,
        lossless: false,
    },
    ImageFormatInfo {
        kind: ImageFormatKind::Webp,
        label: "WebP",
        extension: "webp",
        default_quality: 82,
        lossless: false,
    },
    ImageFormatInfo {
        kind: ImageFormatKind::Jpeg,
        label: "JPEG",
        extension: "jpg",
        default_quality: 86,
        lossless: false,
    },
    ImageFormatInfo {
        kind: ImageFormatKind::Png,
        label: "PNG",
        extension: "png",
        default_quality: 90,
        lossless: true,
    },
];

impl ImageFormatKind {
    pub fn info(self) -> &'static ImageFormatInfo {
        IMAGE_FORMATS
            .iter()
            .find(|format| format.kind == self)
            .expect("all image formats have metadata")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageConfig {
    pub format: ImageFormatKind,
    pub quality: u8,
    pub max_edge: Option<u32>,
}

impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            format: ImageFormatKind::Avif,
            quality: ImageFormatKind::Avif.info().default_quality,
            max_edge: None,
        }
    }
}

impl ImageConfig {
    pub fn extension(&self) -> &'static str {
        self.format.info().extension
    }

    pub fn lossless(&self) -> bool {
        self.format.info().lossless
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoConfig {
    pub container: String,
    pub container_extension: String,
    pub codec: String,
    pub encoder: String,
    pub device: Option<PipelineDevice>,
    pub decode_hw: bool,
    pub scale_hw: bool,
    pub max_edge: Option<u32>,
    pub pixel_format: Option<String>,
    pub options: BTreeMap<String, String>,
    pub audio: AudioMode,
}

impl VideoConfig {
    pub fn initial(capabilities: &Capabilities) -> Self {
        let codecs = capabilities.codecs();
        let codec = ["av1", "h264", "hevc"]
            .iter()
            .find(|codec| codecs.iter().any(|candidate| candidate == *codec))
            .map(|codec| (*codec).to_string())
            .or_else(|| codecs.first().cloned())
            .unwrap_or_default();

        let encoders = capabilities.encoders_for_codec(&codec);
        let encoder = encoders
            .iter()
            .find(|encoder| encoder.name == "libsvtav1")
            .or_else(|| {
                encoders
                    .iter()
                    .find(|encoder| !encoder.backend.is_hardware())
            })
            .or_else(|| encoders.first())
            .copied()
            .map(|encoder| encoder.name.clone())
            .unwrap_or_default();

        let backend = capabilities
            .encoder(&encoder)
            .map(|encoder| encoder.backend)
            .unwrap_or(Backend::Software);

        let device = if backend.is_hardware() {
            capabilities
                .devices_for_backend(backend)
                .into_iter()
                .next()
                .cloned()
        } else {
            None
        };

        let container = capabilities
            .containers
            .iter()
            .find(|container| container.muxer == "mp4")
            .or_else(|| capabilities.containers.first());
        let (container_name, container_extension) = container
            .map(|container| (container.muxer.clone(), container.extension.clone()))
            .unwrap_or_else(|| ("mp4".to_string(), "mp4".to_string()));

        Self {
            container: container_name,
            container_extension,
            codec,
            encoder,
            device,
            decode_hw: false,
            scale_hw: false,
            max_edge: None,
            pixel_format: None,
            options: BTreeMap::new(),
            audio: AudioMode::Auto,
        }
    }

    pub fn backend(&self, capabilities: &Capabilities) -> Option<Backend> {
        capabilities
            .encoder(&self.encoder)
            .map(|encoder| encoder.backend)
    }

    pub fn is_hardware(&self, capabilities: &Capabilities) -> bool {
        self.backend(capabilities).is_some_and(Backend::is_hardware)
    }

    pub fn supports_hardware_decode(&self, capabilities: &Capabilities) -> bool {
        let Some(backend) = self.backend(capabilities) else {
            return false;
        };
        backend.supports_hardware_stages()
            && self.device.is_some()
            && backend
                .hwaccel_name()
                .is_some_and(|name| capabilities.has_hwaccel(name))
    }

    pub fn supports_hardware_scale(&self, capabilities: &Capabilities) -> bool {
        let Some(backend) = self.backend(capabilities) else {
            return false;
        };
        backend.supports_hardware_stages()
            && backend
                .hardware_scale_filter()
                .is_some_and(|name| capabilities.filters.contains(name))
    }

    /// Whether the selected pipeline hands hardware frames to the encoder.
    pub fn uses_hardware_frames(&self, capabilities: &Capabilities) -> bool {
        let Some(backend) = self.backend(capabilities) else {
            return false;
        };
        match backend {
            Backend::Vaapi | Backend::Vulkan => true,
            Backend::Nvenc => self.decode_hw || (self.scale_hw && self.max_edge.is_some()),
            Backend::Software | Backend::Qsv | Backend::Amf | Backend::VideoToolbox => false,
        }
    }

    pub fn validate_static(&self, capabilities: &Capabilities) -> Result<(), String> {
        let Some(encoder) = capabilities.encoder(&self.encoder) else {
            return Err(format!(
                "encoder {} is not available in this FFmpeg build",
                self.encoder
            ));
        };
        if encoder.codec != self.codec {
            return Err(format!(
                "encoder {} does not produce codec {}",
                self.encoder, self.codec
            ));
        }
        if !capabilities
            .containers
            .iter()
            .any(|container| container.muxer == self.container)
        {
            return Err(format!(
                "container {} is not available in this FFmpeg build",
                self.container
            ));
        }
        if !self.audio.supported_in_container(&self.container) {
            return Err(format!(
                "audio mode {} is not supported in container {}",
                self.audio.label(),
                self.container
            ));
        }
        if let Some(encoder) = self.audio.required_encoder() {
            if !capabilities.audio_encoder_available(encoder) {
                return Err(format!(
                    "audio encoder {encoder} is not available in this FFmpeg build"
                ));
            }
        }

        if encoder.backend.is_hardware() {
            let Some(device) = &self.device else {
                return Err(format!(
                    "encoder {} needs a {} device",
                    self.encoder,
                    encoder.backend.label()
                ));
            };
            if device.backend != encoder.backend {
                return Err(format!(
                    "device {} belongs to {}, not {}",
                    device.label,
                    device.backend.label(),
                    encoder.backend.label()
                ));
            }
            if capabilities.device(device.backend, &device.id).is_none() {
                return Err(format!("device {} is no longer available", device.label));
            }
        } else if self.device.is_some() {
            return Err("software encoders cannot use a hardware pipeline device".to_string());
        }

        if self.decode_hw && !self.supports_hardware_decode(capabilities) {
            return Err("hardware decoding is not available for this encoder/device".to_string());
        }
        if self.scale_hw && !self.supports_hardware_scale(capabilities) {
            return Err("hardware scaling is not available for this encoder/device".to_string());
        }

        Ok(())
    }

    pub fn describe_device(&self) -> String {
        self.device
            .as_ref()
            .map(|device| device.label.clone())
            .unwrap_or_else(|| "none".to_string())
    }
}

impl Backend {
    pub fn supports_hardware_stages(self) -> bool {
        matches!(self, Backend::Nvenc | Backend::Vaapi)
    }

    pub fn hardware_scale_filter(self) -> Option<&'static str> {
        match self {
            Backend::Nvenc => Some("scale_cuda"),
            Backend::Vaapi => Some("scale_vaapi"),
            Backend::Qsv => Some("scale_qsv"),
            Backend::Amf => Some("vpp_amf"),
            Backend::Vulkan => Some("scale_vulkan"),
            Backend::VideoToolbox | Backend::Software => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncodeOptions {
    pub video: VideoConfig,
    pub image: ImageConfig,
    pub output_dir: String,
    pub overwrite: bool,
    pub strip_metadata: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedDefaults {
    #[serde(default)]
    pub codecs: BTreeMap<String, SavedCodecChoice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedCodecChoice {
    pub encoder: String,
    #[serde(default)]
    pub device: Option<PipelineDevice>,
}

impl EncodeOptions {
    pub fn initial(capabilities: &Capabilities) -> Self {
        Self {
            video: VideoConfig::initial(capabilities),
            image: ImageConfig::default(),
            output_dir: DEFAULT_OUTPUT_DIR.to_string(),
            overwrite: false,
            strip_metadata: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_modes_are_validated_against_the_container() {
        let capabilities = Capabilities::fixture();
        let mut video = VideoConfig::initial(&capabilities);
        assert!(video.validate_static(&capabilities).is_ok());

        video.container = "webm".to_string();
        video.container_extension = "webm".to_string();
        video.audio = AudioMode::Aac256;
        assert!(video.validate_static(&capabilities).is_err());
        video.audio = AudioMode::Opus160;
        assert!(video.validate_static(&capabilities).is_ok());
        video.audio = AudioMode::Auto;
        assert!(video.validate_static(&capabilities).is_ok());
    }

    #[test]
    fn hardware_stage_support_requires_a_matching_device() {
        let capabilities = Capabilities::fixture();
        let mut video = VideoConfig::initial(&capabilities);
        video.encoder = "av1_nvenc".to_string();
        video.device = None;
        assert!(!video.supports_hardware_decode(&capabilities));
        video.device = capabilities
            .devices_for_backend(Backend::Nvenc)
            .into_iter()
            .next()
            .cloned();
        assert!(video.supports_hardware_decode(&capabilities));
        assert!(video.supports_hardware_scale(&capabilities));
    }

    #[test]
    fn image_formats_have_complete_metadata() {
        for kind in [
            ImageFormatKind::Avif,
            ImageFormatKind::Webp,
            ImageFormatKind::Jpeg,
            ImageFormatKind::Png,
        ] {
            let info = kind.info();
            assert_eq!(info.kind, kind);
            assert!(!info.label.is_empty());
            assert!(!info.extension.is_empty());
            assert!(info.default_quality <= 100);
        }
        assert!(ImageFormatKind::Png.info().lossless);
    }
}

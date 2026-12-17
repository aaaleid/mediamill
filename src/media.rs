//! Media type detection and metadata inspection.

use serde::Deserialize;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Video,
    Image,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Video => "video",
            MediaKind::Image => "image",
        }
    }
}

const VIDEO_EXTENSIONS: &[&str] = &[
    "3g2", "3gp", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts", "ogv",
    "ts", "webm", "wmv",
];

const IMAGE_EXTENSIONS: &[&str] = &[
    "avif", "bmp", "gif", "heic", "heif", "jpeg", "jpg", "jxl", "png", "tif", "tiff", "webp",
];

pub fn media_kind(path: &Path) -> Option<MediaKind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if VIDEO_EXTENSIONS.contains(&extension.as_str()) {
        Some(MediaKind::Video)
    } else if IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        Some(MediaKind::Image)
    } else {
        None
    }
}

pub fn is_avif(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("avif"))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub duration: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_codec: Option<String>,
    pub pixel_format: Option<String>,
    pub audio_codecs: Vec<String>,
    pub video_streams: Vec<VideoStreamInfo>,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub bit_rate: Option<u64>,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoStreamInfo {
    pub index: usize,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: Option<String>,
    pub default: bool,
    pub attached_pic: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub index: usize,
    pub codec: String,
    pub channels: u32,
    pub default: bool,
}

#[derive(Debug, Deserialize)]
struct ProbeOutput {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    format: Option<ProbeFormat>,
}

#[derive(Debug, Deserialize)]
struct ProbeStream {
    index: Option<u32>,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    channels: Option<u32>,
    pix_fmt: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    disposition: ProbeDisposition,
}

#[derive(Debug, Default, Deserialize)]
struct ProbeDisposition {
    #[serde(default)]
    default: Option<i32>,
    #[serde(default)]
    attached_pic: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
}

/// Run `ffprobe` and return the metadata MediaMill needs.
pub fn probe(path: &Path) -> Result<MediaInfo, String> {
    let output = Command::new("ffprobe")
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|err| format!("could not run ffprobe: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = last_line(&stderr).unwrap_or("ffprobe failed");
        return Err(format!("ffprobe could not read the file: {detail}"));
    }

    let json = String::from_utf8_lossy(&output.stdout);
    let mut info = parse_probe_json(&json)?;
    info.size = info
        .size
        .max(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
    Ok(info)
}

fn parse_probe_json(json: &str) -> Result<MediaInfo, String> {
    let parsed: ProbeOutput =
        serde_json::from_str(json).map_err(|err| format!("invalid ffprobe JSON: {err}"))?;

    let mut info = MediaInfo::default();

    if let Some(format) = &parsed.format {
        info.duration = format.duration.as_deref().and_then(parse_f64);
        info.size = format.size.as_deref().and_then(parse_u64).unwrap_or(0);
        info.bit_rate = format.bit_rate.as_deref().and_then(parse_u64);
    }

    let mut found_video = false;
    for stream in parsed.streams {
        let index = stream.index.unwrap_or(0) as usize;
        let default = stream.disposition.default.unwrap_or(0) != 0;
        let attached_pic = stream.disposition.attached_pic.unwrap_or(0) != 0;
        match stream.codec_type.as_deref() {
            Some("video") => {
                let codec = stream.codec_name.clone().unwrap_or_default();
                let width = stream.width.unwrap_or(0);
                let height = stream.height.unwrap_or(0);
                info.video_streams.push(VideoStreamInfo {
                    index,
                    codec: codec.clone(),
                    width,
                    height,
                    pixel_format: stream.pix_fmt.clone(),
                    default,
                    attached_pic,
                });
                if !found_video {
                    found_video = true;
                    info.video_codec = Some(codec);
                    info.pixel_format = stream.pix_fmt.clone();
                    info.width = stream.width;
                    info.height = stream.height;
                    if info.bit_rate.is_none() {
                        info.bit_rate = stream.bit_rate.as_deref().and_then(parse_u64);
                    }
                }
            }
            Some("audio") => {
                if let Some(codec) = stream.codec_name {
                    info.audio_codecs.push(codec.clone());
                    info.audio_streams.push(AudioStreamInfo {
                        index,
                        codec,
                        channels: stream.channels.unwrap_or(0),
                        default,
                    });
                }
            }
            _ => {}
        }
    }

    Ok(info)
}

impl MediaInfo {
    pub fn select_video(&mut self, index: usize) -> Result<(), String> {
        let stream = self
            .video_streams
            .iter()
            .find(|stream| stream.index == index)
            .cloned()
            .ok_or_else(|| format!("video stream {index} was not found"))?;
        self.video_codec = Some(stream.codec);
        self.pixel_format = stream.pixel_format;
        self.width = Some(stream.width);
        self.height = Some(stream.height);
        Ok(())
    }
}

fn parse_f64(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_u64(value: &str) -> Option<u64> {
    value.parse::<u64>().ok()
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|line| !line.is_empty())
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn format_duration(seconds: Option<f64>) -> String {
    let Some(remaining) = seconds.filter(|v| *v >= 0.0) else {
        return "-".to_string();
    };
    let total = remaining.round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_and_image_extensions() {
        assert_eq!(media_kind(Path::new("clip.MP4")), Some(MediaKind::Video));
        assert_eq!(media_kind(Path::new("photo.JPeG")), Some(MediaKind::Image));
        assert_eq!(media_kind(Path::new("notes.txt")), None);
        assert_eq!(media_kind(Path::new("no-extension")), None);
    }

    #[test]
    fn parses_ffprobe_json() {
        let json = r#"{
            "streams": [
                {"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,
                 "bit_rate":"61000000"},
                {"codec_type":"audio","codec_name":"aac"},
                {"codec_type":"audio","codec_name":"opus"}
            ],
            "format": {"duration":"12.5","size":"12345","bit_rate":"7000000"}
        }"#;

        let info = parse_probe_json(json).unwrap();
        assert_eq!(info.width, Some(3840));
        assert_eq!(info.height, Some(2160));
        assert_eq!(info.video_codec.as_deref(), Some("hevc"));
        assert_eq!(info.audio_codecs, vec!["aac", "opus"]);
        assert_eq!(info.duration, Some(12.5));
        assert_eq!(info.size, 12345);
        assert_eq!(info.bit_rate, Some(7_000_000));
    }

    #[test]
    fn parses_rotation_and_missing_audio() {
        let json = r#"{
            "streams": [{"codec_type":"video","codec_name":"hevc","width":2160,"height":3840}],
            "format": {"duration":"0.0","size":"42"}
        }"#;
        let info = parse_probe_json(json).unwrap();
        assert_eq!(info.width, Some(2160));
        assert_eq!(info.audio_codecs, Vec::<String>::new());
        assert_eq!(info.duration, Some(0.0));
    }

    #[test]
    fn parses_stream_indexes_dispositions_and_audio_channels() {
        let json = r#"{
            "streams": [
                {"index":0,"codec_type":"video","codec_name":"h264","width":1920,"height":1080,
                 "pix_fmt":"yuv420p","disposition":{"default":1,"attached_pic":0}},
                {"index":1,"codec_type":"audio","codec_name":"aac","channels":2,
                 "disposition":{"default":1}},
                {"index":2,"codec_type":"audio","codec_name":"apple_apac","channels":4,
                 "disposition":{"default":0}},
                {"index":3,"codec_type":"video","codec_name":"mjpeg","width":600,"height":600,
                 "disposition":{"attached_pic":1}}
            ],
            "format": {"duration":"2.0","size":"12345"}
        }"#;

        let info = parse_probe_json(json).unwrap();
        assert_eq!(info.video_streams.len(), 2);
        assert_eq!(info.audio_streams.len(), 2);
        assert_eq!(info.video_streams[0].index, 0);
        assert!(info.video_streams[0].default);
        assert!(!info.video_streams[0].attached_pic);
        assert!(info.video_streams[1].attached_pic);
        assert_eq!(info.audio_streams[0].index, 1);
        assert_eq!(info.audio_streams[0].channels, 2);
        assert_eq!(info.audio_streams[1].index, 2);
        assert_eq!(info.audio_streams[1].codec, "apple_apac");
        assert!(!info.audio_streams[1].default);
    }

    #[test]
    fn formats_sizes_and_durations() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_duration(Some(65.2)), "1:05");
        assert_eq!(format_duration(Some(3661.0)), "1:01:01");
        assert_eq!(format_duration(None), "-");
    }
}

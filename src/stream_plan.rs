//! Select the input streams that a video job is allowed to decode.

use crate::capabilities::Capabilities;
use crate::config::{AudioMode, VideoConfig};
use crate::media::{AudioStreamInfo, MediaInfo, VideoStreamInfo};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSelection {
    pub index: usize,
    pub codec: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamPlan {
    pub video: usize,
    pub audio: Vec<AudioSelection>,
    pub warnings: Vec<String>,
}

pub fn plan_video_streams(
    info: &MediaInfo,
    video: &VideoConfig,
    capabilities: &Capabilities,
) -> Result<StreamPlan, String> {
    let video_stream = choose_video(info, capabilities)
        .ok_or_else(|| "no decodable video stream was found in the file".to_string())?;

    let mut plan = StreamPlan {
        video: video_stream.index,
        ..StreamPlan::default()
    };

    if video.audio != AudioMode::Mute {
        for stream in &info.audio_streams {
            if capabilities.audio_decodable(&stream.codec) {
                plan.audio.push(AudioSelection {
                    index: stream.index,
                    codec: stream.codec.clone(),
                });
            } else {
                plan.warnings.push(audio_warning(stream));
            }
        }
    }

    apply_audio_encoder_policy(video, capabilities, &mut plan);
    Ok(plan)
}

fn apply_audio_encoder_policy(
    video: &VideoConfig,
    capabilities: &Capabilities,
    plan: &mut StreamPlan,
) {
    if plan.audio.is_empty() || video.audio == AudioMode::Mute {
        return;
    }

    match video.audio {
        AudioMode::Auto => {
            let web = matches!(video.container.as_str(), "webm" | "ogg");
            let copyable = |codec: &str| {
                if web {
                    matches!(codec, "opus" | "vorbis")
                } else {
                    codec == "aac"
                }
            };
            if plan.audio.iter().all(|audio| copyable(&audio.codec)) {
                return;
            }
            let encoder = if web { "libopus" } else { "aac" };
            if capabilities.audio_encoder_available(encoder) {
                return;
            }
            omit_without_encoder(plan, encoder, copyable);
        }
        AudioMode::Aac256 => {
            if !capabilities.audio_encoder_available("aac") {
                omit_without_encoder(plan, "aac", |_| false);
            }
        }
        AudioMode::Opus160 => {
            if !capabilities.audio_encoder_available("libopus") {
                omit_without_encoder(plan, "libopus", |_| false);
            }
        }
        AudioMode::Mute => {}
    }
}

fn omit_without_encoder(plan: &mut StreamPlan, encoder: &str, keep: impl Fn(&str) -> bool) {
    let audio = std::mem::take(&mut plan.audio);
    for stream in audio {
        if keep(&stream.codec) {
            plan.audio.push(stream);
        } else {
            plan.warnings.push(format!(
                "Audio stream #{} ({}) was omitted: the {encoder} encoder is unavailable in this FFmpeg build.",
                stream.index, stream.codec
            ));
        }
    }
}

fn choose_video<'a>(
    info: &'a MediaInfo,
    capabilities: &Capabilities,
) -> Option<&'a VideoStreamInfo> {
    info.video_streams
        .iter()
        .filter(|stream| !stream.attached_pic)
        .filter(|stream| capabilities.video_decodable(&stream.codec))
        .max_by(|left, right| {
            video_score(left)
                .cmp(&video_score(right))
                .then_with(|| right.index.cmp(&left.index))
        })
}

fn video_score(stream: &VideoStreamInfo) -> u64 {
    let area = u64::from(stream.width) * u64::from(stream.height);
    area + if stream.default { 5_000_000 } else { 0 }
}

fn audio_warning(stream: &AudioStreamInfo) -> String {
    let codec = if stream.codec.is_empty() {
        "unknown"
    } else {
        stream.codec.as_str()
    };
    format!(
        "Audio stream #{} ({codec}) was omitted: this FFmpeg build has no decoder for it.",
        stream.index
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EncodeOptions, VideoConfig};
    use crate::media::{AudioStreamInfo, MediaInfo, VideoStreamInfo};

    fn info(video: Vec<VideoStreamInfo>, audio: Vec<AudioStreamInfo>) -> MediaInfo {
        MediaInfo {
            video_streams: video,
            audio_streams: audio,
            ..MediaInfo::default()
        }
    }

    fn video_stream(index: usize, codec: &str, width: u32, height: u32) -> VideoStreamInfo {
        VideoStreamInfo {
            index,
            codec: codec.to_string(),
            width,
            height,
            ..VideoStreamInfo::default()
        }
    }

    fn audio_stream(index: usize, codec: &str) -> AudioStreamInfo {
        AudioStreamInfo {
            index,
            codec: codec.to_string(),
            ..AudioStreamInfo::default()
        }
    }

    fn options() -> VideoConfig {
        EncodeOptions::initial(&Capabilities::fixture()).video
    }

    #[test]
    fn follows_ffmpeg_preferred_video_scoring() {
        let capabilities = Capabilities::fixture();
        let mut info = info(
            vec![
                video_stream(0, "av1", 16, 16),
                video_stream(1, "av1", 80, 40),
            ],
            Vec::new(),
        );
        let plan = plan_video_streams(&info, &options(), &capabilities).unwrap();
        assert_eq!(plan.video, 1);

        info.video_streams[0].width = 1920;
        info.video_streams[0].height = 1080;
        info.video_streams[0].default = true;
        info.video_streams[1].width = 4096;
        info.video_streams[1].height = 2160;
        info.video_streams[1].default = false;
        let plan = plan_video_streams(&info, &options(), &capabilities).unwrap();
        assert_eq!(plan.video, 1);
    }

    #[test]
    fn skips_attached_pictures_and_undecodable_audio() {
        let capabilities = Capabilities::fixture();
        let info = info(
            vec![
                VideoStreamInfo {
                    attached_pic: true,
                    width: 4000,
                    height: 4000,
                    ..video_stream(0, "av1", 4000, 4000)
                },
                video_stream(1, "av1", 1280, 720),
            ],
            vec![audio_stream(2, "aac"), audio_stream(3, "apple_apac")],
        );
        let plan = plan_video_streams(&info, &options(), &capabilities).unwrap();
        assert_eq!(plan.video, 1);
        assert_eq!(
            plan.audio,
            vec![AudioSelection {
                index: 2,
                codec: "aac".to_string()
            }]
        );
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].contains("apple_apac"));
    }

    #[test]
    fn mute_produces_no_audio_plan_or_warnings() {
        let capabilities = Capabilities::fixture();
        let info = info(
            vec![video_stream(0, "av1", 1280, 720)],
            vec![audio_stream(1, "apple_apac")],
        );
        let mut video = options();
        video.audio = AudioMode::Mute;
        let plan = plan_video_streams(&info, &video, &capabilities).unwrap();
        assert!(plan.audio.is_empty());
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn preserves_copyable_audio_when_the_transcode_encoder_is_missing() {
        let mut capabilities = Capabilities::fixture();
        capabilities.audio_encoders.remove("aac");
        let info = info(
            vec![video_stream(0, "av1", 1280, 720)],
            vec![audio_stream(1, "aac"), audio_stream(2, "pcm_s16le")],
        );
        let plan = plan_video_streams(&info, &options(), &capabilities).unwrap();
        assert_eq!(plan.audio.len(), 1);
        assert_eq!(plan.audio[0].codec, "aac");
        assert!(
            plan.warnings
                .iter()
                .any(|warning| warning.contains("aac encoder"))
        );
    }

    #[test]
    fn omits_explicit_audio_mode_when_its_encoder_is_missing() {
        let mut capabilities = Capabilities::fixture();
        capabilities.audio_encoders.remove("libopus");
        let info = info(
            vec![video_stream(0, "av1", 1280, 720)],
            vec![audio_stream(1, "aac")],
        );
        let mut video = options();
        video.audio = AudioMode::Opus160;
        let plan = plan_video_streams(&info, &video, &capabilities).unwrap();
        assert!(plan.audio.is_empty());
        assert!(
            plan.warnings
                .iter()
                .any(|warning| warning.contains("libopus"))
        );
    }

    #[test]
    fn reports_when_no_video_stream_is_usable() {
        let capabilities = Capabilities::fixture();
        let info = info(
            vec![video_stream(0, "unknown_codec", 1280, 720)],
            Vec::new(),
        );
        assert!(plan_video_streams(&info, &options(), &capabilities).is_err());
    }
}

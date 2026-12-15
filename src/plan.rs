//! Queue planning: turns selected inputs and UI options into concrete jobs.

use crate::media::{MediaKind, media_kind};
use crate::profiles::{IMAGE_PROFILES, ImageProfile, VIDEO_PROFILES, VideoProfile};
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_OUTPUT_DIR: &str = "mediamill-output";
pub const MAX_CRF: u8 = 51;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMode {
    Auto,
    Aac256,
    Mute,
}

pub const AUDIO_MODES: [AudioMode; 3] = [AudioMode::Auto, AudioMode::Aac256, AudioMode::Mute];

impl AudioMode {
    pub fn label(self) -> &'static str {
        match self {
            AudioMode::Auto => "Auto",
            AudioMode::Aac256 => "AAC 256k",
            AudioMode::Mute => "Mute",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            AudioMode::Auto => {
                "Copy AAC audio untouched; transcode other codecs to AAC 256k for MP4."
            }
            AudioMode::Aac256 => "Always re-encode audio as AAC 256k.",
            AudioMode::Mute => "Remove audio from video outputs.",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EncodeOptions {
    pub video_profile: VideoProfile,
    pub video_crf: u8,
    pub video_max_edge: Option<u32>,
    pub image_profile: ImageProfile,
    pub image_quality: u8,
    pub image_max_edge: Option<u32>,
    pub audio: AudioMode,
    pub strip_metadata: bool,
    pub overwrite: bool,
    pub output_dir: String,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            video_profile: VIDEO_PROFILES[0],
            video_crf: VIDEO_PROFILES[0].default_crf,
            video_max_edge: None,
            image_profile: IMAGE_PROFILES[0],
            image_quality: IMAGE_PROFILES[0].default_quality,
            image_max_edge: None,
            audio: AudioMode::Auto,
            strip_metadata: false,
            overwrite: false,
            output_dir: DEFAULT_OUTPUT_DIR.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub source: PathBuf,
    pub target: PathBuf,
    pub kind: MediaKind,
    pub options: EncodeOptions,
}

impl Job {
    pub fn profile_label(&self) -> &'static str {
        match self.kind {
            MediaKind::Video => self.options.video_profile.label,
            MediaKind::Image => self.options.image_profile.label,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub jobs: Vec<Job>,
    pub skipped: Vec<Skipped>,
}

/// Build the output queue. Existing outputs are skipped unless overwrite is on.
/// A source file is never allowed to be its own output target.
pub fn plan_jobs(files: &[PathBuf], options: &EncodeOptions) -> Plan {
    let mut plan = Plan::default();
    let mut sources = BTreeSet::new();
    let mut planned_targets = BTreeSet::new();

    for file in files {
        sources.insert(file);
    }

    for source in sources {
        let Some(kind) = media_kind(source) else {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: None,
                reason: "unsupported file type".to_string(),
            });
            continue;
        };

        if !source.is_file() {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: None,
                reason: "file no longer exists".to_string(),
            });
            continue;
        }

        let extension = match kind {
            MediaKind::Video => options.video_profile.extension,
            MediaKind::Image => options.image_profile.extension,
        };
        let Some(stem) = source.file_stem() else {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: None,
                reason: "cannot determine an output name".to_string(),
            });
            continue;
        };

        let output_dir = output_dir_for(&options.output_dir, source);
        let mut file_name = OsString::from(stem);
        file_name.push(".");
        file_name.push(extension);
        let target = output_dir.join(file_name);

        if same_file(source, &target) {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: Some(target),
                reason: "output would overwrite the source; choose another output folder"
                    .to_string(),
            });
            continue;
        }

        if target.is_dir() {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: Some(target),
                reason: "output path is a directory".to_string(),
            });
            continue;
        }

        if target.exists() && !options.overwrite {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: Some(target),
                reason: "output already exists (overwrite is off)".to_string(),
            });
            continue;
        }

        if !planned_targets.insert(target_key(&target)) {
            plan.skipped.push(Skipped {
                source: source.clone(),
                target: Some(target),
                reason: "another selected file maps to the same output path".to_string(),
            });
            continue;
        }

        plan.jobs.push(Job {
            source: source.clone(),
            target,
            kind,
            options: options.clone(),
        });
    }

    plan
}

/// Resolve the output folder. Relative paths are relative to the source file.
pub fn output_dir_for(output_dir: &str, source: &Path) -> PathBuf {
    let requested = output_dir.trim();
    let requested = if requested.is_empty() {
        DEFAULT_OUTPUT_DIR
    } else {
        requested
    };
    let expanded = expand_tilde(requested);
    if expanded.is_absolute() {
        expanded
    } else {
        source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(expanded)
    }
}

pub fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = input.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(input)
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn target_key(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if let Ok(parent) = fs::canonicalize(parent) {
        if let Some(name) = target.file_name() {
            return parent.join(name);
        }
    }
    absolute_lexical(target)
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };

    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn image_options(output: impl Into<String>) -> EncodeOptions {
        EncodeOptions {
            video_profile: VIDEO_PROFILES[1],
            image_profile: IMAGE_PROFILES[2],
            image_quality: 80,
            output_dir: output.into(),
            ..EncodeOptions::default()
        }
    }

    #[test]
    fn default_options_use_the_documented_profiles() {
        let options = EncodeOptions::default();
        assert_eq!(options.video_profile.label, "AV1 Archive");
        assert_eq!(options.video_crf, 24);
        assert_eq!(options.image_profile.label, "AVIF");
        assert_eq!(options.output_dir, DEFAULT_OUTPUT_DIR);
        assert_eq!(options.audio, AudioMode::Auto);
        assert!(!options.overwrite);
        assert!(!options.strip_metadata);
    }

    #[test]
    fn plans_video_and_image_targets_with_their_profile_extensions() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("clip.mov");
        let image = temp.path().join("still.png");
        fs::write(&video, b"x").unwrap();
        fs::write(&image, b"x").unwrap();

        let options = image_options("converted");
        let plan = plan_jobs(&[video.clone(), image.clone()], &options);
        assert_eq!(plan.jobs.len(), 2);
        assert!(plan.skipped.is_empty());

        let video_job = plan.jobs.iter().find(|job| job.source == video).unwrap();
        assert_eq!(video_job.kind, MediaKind::Video);
        assert_eq!(video_job.target, temp.path().join("converted/clip.mp4"));
        assert_eq!(video_job.profile_label(), "AV1 Compact");

        let image_job = plan.jobs.iter().find(|job| job.source == image).unwrap();
        assert_eq!(image_job.kind, MediaKind::Image);
        assert_eq!(image_job.target, temp.path().join("converted/still.jpg"));
    }

    #[test]
    fn refuses_to_map_an_input_onto_itself() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("clip.mp4");
        fs::write(&video, b"x").unwrap();
        let options = EncodeOptions {
            output_dir: ".".to_string(),
            overwrite: true,
            ..EncodeOptions::default()
        };
        let plan = plan_jobs(&[video], &options);
        assert!(plan.jobs.is_empty());
        assert_eq!(plan.skipped.len(), 1);
        assert!(plan.skipped[0].reason.contains("overwrite the source"));
    }

    #[test]
    fn skips_existing_outputs_unless_overwrite_is_enabled() {
        let temp = tempdir().unwrap();
        let source_dir = temp.path().join("in");
        let output_dir = temp.path().join("out");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&output_dir).unwrap();
        let video = source_dir.join("clip.mp4");
        fs::write(&video, b"x").unwrap();
        fs::write(output_dir.join("clip.mp4"), b"old").unwrap();

        let options = EncodeOptions {
            output_dir: output_dir.to_string_lossy().into_owned(),
            ..EncodeOptions::default()
        };
        let plan = plan_jobs(std::slice::from_ref(&video), &options);
        assert!(plan.jobs.is_empty());
        assert!(plan.skipped[0].reason.contains("already exists"));

        let options = EncodeOptions {
            overwrite: true,
            ..options
        };
        let plan = plan_jobs(&[video], &options);
        assert_eq!(plan.jobs.len(), 1);
    }

    #[test]
    fn detects_colliding_output_names() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("a/clip.mp4");
        let second = temp.path().join("b/clip.mp4");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        fs::create_dir_all(second.parent().unwrap()).unwrap();
        fs::write(&first, b"x").unwrap();
        fs::write(&second, b"x").unwrap();
        let output = temp.path().join("out");

        let options = EncodeOptions {
            output_dir: output.to_string_lossy().into_owned(),
            ..EncodeOptions::default()
        };
        let plan = plan_jobs(&[first, second], &options);
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(plan.skipped.len(), 1);
        assert!(plan.skipped[0].reason.contains("same output path"));
    }

    #[test]
    fn resolves_relative_output_folders_per_source() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("clip.mp4");
        fs::write(&video, b"x").unwrap();
        assert_eq!(
            output_dir_for("mediamill-output", &video),
            temp.path().join("mediamill-output")
        );
        let absolute = temp.path().join("archive");
        assert_eq!(
            output_dir_for(&absolute.to_string_lossy(), &video),
            absolute
        );
    }

    #[test]
    fn edge_labels_are_readable() {
        assert_eq!(edge_label(None), "Original");
        assert_eq!(edge_label(Some(1080)), "1080 px long edge");
    }
}

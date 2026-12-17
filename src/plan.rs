use crate::capabilities::codec_label;
use crate::image_support::ImageSupport;
use crate::media::{MediaKind, media_kind};
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub use crate::config::{
    AUDIO_MODES, AudioMode, DEFAULT_OUTPUT_DIR, EDGE_OPTIONS, EncodeOptions, MAX_IMAGE_QUALITY,
    MIN_IMAGE_QUALITY, edge_label,
};

#[derive(Clone, Debug)]
pub struct Job {
    pub source: PathBuf,
    pub target: PathBuf,
    pub kind: MediaKind,
    pub options: EncodeOptions,
}

impl Job {
    pub fn output_label(&self) -> String {
        match self.kind {
            MediaKind::Video => format!(
                "{} · {}",
                codec_label(&self.options.video.codec),
                self.options.video.encoder
            ),
            MediaKind::Image => self.options.image.format.info().label.to_string(),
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
    plan_jobs_with_image_support(files, options, &ImageSupport::fixture())
}

pub fn plan_jobs_with_image_support(
    files: &[PathBuf],
    options: &EncodeOptions,
    image_support: &ImageSupport,
) -> Plan {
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

        if kind == MediaKind::Image {
            let extension = source
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or_default();
            if !image_support.input_supported(extension) {
                let hint = image_support
                    .input_hint(extension)
                    .unwrap_or_else(|| "the required decoder is unavailable".to_string());
                plan.skipped.push(Skipped {
                    source: source.clone(),
                    target: None,
                    reason: format!("{extension} image input is unavailable: {hint}"),
                });
                continue;
            }
            if !image_support.output_supported(options.image.format) {
                let hint = image_support
                    .output_hint(options.image.format)
                    .unwrap_or_else(|| "the required encoder is unavailable".to_string());
                plan.skipped.push(Skipped {
                    source: source.clone(),
                    target: None,
                    reason: format!(
                        "{} image output is unavailable: {hint}",
                        options.image.format.info().label
                    ),
                });
                continue;
            }
        }

        let extension = match kind {
            MediaKind::Video => options.video.container_extension.as_str(),
            MediaKind::Image => options.image.extension(),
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
    use crate::config::{ImageConfig, ImageFormatKind, VideoConfig};
    use crate::image_support::FormatSupport;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    fn test_options(output: impl Into<String>) -> EncodeOptions {
        EncodeOptions {
            video: VideoConfig {
                container: "mp4".to_string(),
                container_extension: "mp4".to_string(),
                codec: "h264".to_string(),
                encoder: "libx264".to_string(),
                device: None,
                decode_hw: false,
                scale_hw: false,
                max_edge: None,
                pixel_format: None,
                options: BTreeMap::new(),
                audio: AudioMode::Auto,
            },
            image: ImageConfig {
                format: ImageFormatKind::Jpeg,
                quality: 80,
                max_edge: None,
            },
            output_dir: output.into(),
            overwrite: false,
            strip_metadata: false,
        }
    }

    #[test]
    fn plans_video_and_image_targets_with_their_extensions() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("clip.mov");
        let image = temp.path().join("still.png");
        fs::write(&video, b"x").unwrap();
        fs::write(&image, b"x").unwrap();

        let options = test_options("converted");
        let plan = plan_jobs(&[video.clone(), image.clone()], &options);
        assert_eq!(plan.jobs.len(), 2);
        assert!(plan.skipped.is_empty());

        let video_job = plan.jobs.iter().find(|job| job.source == video).unwrap();
        assert_eq!(video_job.kind, MediaKind::Video);
        assert_eq!(video_job.target, temp.path().join("converted/clip.mp4"));
        assert_eq!(video_job.output_label(), "H.264 / AVC · libx264");

        let image_job = plan.jobs.iter().find(|job| job.source == image).unwrap();
        assert_eq!(image_job.kind, MediaKind::Image);
        assert_eq!(image_job.target, temp.path().join("converted/still.jpg"));
    }

    #[test]
    fn refuses_to_map_an_input_onto_itself() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("clip.mp4");
        fs::write(&video, b"x").unwrap();
        let mut options = test_options(".");
        options.overwrite = true;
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

        let mut options = test_options(output_dir.to_string_lossy().into_owned());
        let plan = plan_jobs(std::slice::from_ref(&video), &options);
        assert!(plan.jobs.is_empty());
        assert!(plan.skipped[0].reason.contains("already exists"));

        options.overwrite = true;
        let plan = plan_jobs(&[video], &options);
        assert_eq!(plan.jobs.len(), 1);
    }

    #[test]
    fn skips_images_with_unavailable_input_or_output_support() {
        let temp = tempdir().unwrap();
        let heic = temp.path().join("still.heic");
        let png = temp.path().join("still.png");
        fs::write(&heic, b"x").unwrap();
        fs::write(&png, b"x").unwrap();
        let options = test_options("out");

        let mut support = ImageSupport::fixture();
        support
            .formats
            .insert("heic".to_string(), FormatSupport::default());
        let plan = plan_jobs_with_image_support(std::slice::from_ref(&heic), &options, &support);
        assert!(plan.jobs.is_empty());
        assert!(
            plan.skipped[0].reason.contains("libheif"),
            "{:?}",
            plan.skipped
        );

        let mut support = ImageSupport::fixture();
        support.formats.insert(
            "webp".to_string(),
            FormatSupport {
                read: true,
                write: false,
            },
        );
        let mut options = options;
        options.image.format = ImageFormatKind::Webp;
        let plan = plan_jobs_with_image_support(std::slice::from_ref(&png), &options, &support);
        assert!(plan.jobs.is_empty());
        assert!(
            plan.skipped[0].reason.contains("libwebp"),
            "{:?}",
            plan.skipped
        );

        let avif = temp.path().join("still.avif");
        fs::write(&avif, b"x").unwrap();
        let mut support = ImageSupport::fixture();
        support.avif_input = false;
        let mut options = test_options("out-avif");
        options.image.format = ImageFormatKind::Jpeg;
        let plan = plan_jobs_with_image_support(std::slice::from_ref(&avif), &options, &support);
        assert!(plan.jobs.is_empty());
        assert!(
            plan.skipped[0].reason.contains("AV1 decoder"),
            "{:?}",
            plan.skipped
        );

        let mut support = ImageSupport::fixture();
        support.avif_output_avifenc = false;
        support.avif_output_ffmpeg = false;
        options.image.format = ImageFormatKind::Avif;
        let plan = plan_jobs_with_image_support(std::slice::from_ref(&png), &options, &support);
        assert!(plan.jobs.is_empty());
        assert!(
            plan.skipped[0].reason.contains("libavif"),
            "{:?}",
            plan.skipped
        );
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

        let options = test_options(output.to_string_lossy().into_owned());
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

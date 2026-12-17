//! Command construction and the background batch runner.

use crate::capabilities::Backend;
use crate::capabilities::Capabilities;
use crate::config::{
    AudioMode, EncodeOptions, ImageFormatInfo, ImageFormatKind, MAX_IMAGE_QUALITY,
    MIN_IMAGE_QUALITY, VideoConfig,
};
use crate::media::{MediaInfo, MediaKind, is_avif, probe};
use crate::plan::{Job, same_file};
use crate::stream_plan::{StreamPlan, plan_video_streams};
use crate::tools::{avifenc_usable, capture_with_timeout, on_path};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CANCELLED_MESSAGE: &str = "Cancelled";

#[derive(Clone, Debug)]
pub struct JobOutcome {
    pub index: usize,
    pub source: PathBuf,
    pub target: PathBuf,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub elapsed: Duration,
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

impl JobOutcome {
    pub fn succeeded(&self) -> bool {
        self.error.is_none()
    }
}

#[derive(Debug)]
pub enum EngineEvent {
    JobStarted {
        index: usize,
    },
    Progress {
        index: usize,
        fraction: Option<f64>,
        speed: Option<f64>,
        fps: Option<f64>,
    },
    JobFinished {
        index: usize,
        outcome: JobOutcome,
    },
    BatchFinished {
        cancelled: bool,
    },
}

pub struct Engine {
    pub events: Receiver<EngineEvent>,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(jobs: Vec<Job>, capabilities: Capabilities) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let join = thread::spawn(move || run_batch(jobs, capabilities, sender, worker_cancel));

        Self {
            events: receiver,
            cancel,
            join: Some(join),
        }
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn join(mut self) {
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn run_batch(
    jobs: Vec<Job>,
    capabilities: Capabilities,
    sender: Sender<EngineEvent>,
    cancel: Arc<AtomicBool>,
) {
    let mut cancelled = false;

    for (index, job) in jobs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        let _ = sender.send(EngineEvent::JobStarted { index });
        let outcome = encode_job(job, index, &capabilities, &sender, &cancel);
        if outcome.error.as_deref() == Some(CANCELLED_MESSAGE) {
            cancelled = true;
        }
        let _ = sender.send(EngineEvent::JobFinished { index, outcome });

        if cancelled {
            break;
        }
    }

    let _ = sender.send(EngineEvent::BatchFinished { cancelled });
}

fn encode_job(
    job: &Job,
    index: usize,
    capabilities: &Capabilities,
    sender: &Sender<EngineEvent>,
    cancel: &AtomicBool,
) -> JobOutcome {
    let started = Instant::now();
    let input_bytes = fs::metadata(&job.source).map(|m| m.len()).unwrap_or(0);

    let (result, warnings) = if cancel.load(Ordering::Relaxed) {
        (Err(CANCELLED_MESSAGE.to_string()), Vec::new())
    } else {
        match job.kind {
            MediaKind::Video => {
                let result = encode_video(job, index, capabilities, sender, cancel);
                let warnings = result.clone().unwrap_or_default();
                (result.map(|_| ()), warnings)
            }
            MediaKind::Image => (encode_image(job, index, sender, cancel), Vec::new()),
        }
    };

    let output_bytes = if result.is_ok() {
        fs::metadata(&job.target).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };

    JobOutcome {
        index,
        source: job.source.clone(),
        target: job.target.clone(),
        input_bytes,
        output_bytes,
        elapsed: started.elapsed(),
        error: result.err(),
        warnings,
    }
}

fn encode_video(
    job: &Job,
    index: usize,
    capabilities: &Capabilities,
    sender: &Sender<EngineEvent>,
    cancel: &AtomicBool,
) -> Result<Vec<String>, String> {
    require_tool("ffmpeg", "FFmpeg is required for video conversion.")?;
    require_tool("ffprobe", "ffprobe is required to inspect video files.")?;

    ensure_safe_target(job)?;
    ensure_parent(&job.target)?;

    let mut info = probe(&job.source)?;
    let plan = plan_video_streams(&info, &job.options.video, capabilities)?;
    info.select_video(plan.video)?;
    let duration = info.duration;
    let extension = job
        .target
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("mp4");
    let output_temp = TempPath::new(temp_path_in(
        job.target.parent().unwrap_or_else(|| Path::new(".")),
        extension,
    ));
    let (log_path, log_file) = create_log_file()?;
    let log = TempPath::new(log_path);

    let mut command = build_video_command_with_plan(job, &info, &plan, output_temp.path())?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_file));

    let mut child = command
        .spawn()
        .map_err(|err| format!("could not start ffmpeg: {err}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "could not read ffmpeg progress output".to_string())?;
    let progress_sender = sender.clone();
    let progress_reader = thread::spawn(move || {
        read_progress(stdout, duration, index, progress_sender);
    });

    let (status, was_cancelled) = wait_for_child(&mut child, cancel)?;
    let _ = progress_reader.join();
    let stderr = fs::read_to_string(log.path()).unwrap_or_default();

    if was_cancelled {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let status = status.ok_or_else(|| "ffmpeg exited without a status".to_string())?;
    if !status.success() {
        return Err(tool_error("ffmpeg", &stderr, status.code()));
    }

    output_temp.persist(&job.target, job.options.overwrite)?;
    Ok(plan.warnings)
}

fn encode_image(
    job: &Job,
    index: usize,
    sender: &Sender<EngineEvent>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    ensure_safe_target(job)?;
    ensure_parent(&job.target)?;

    let options = &job.options;
    let image = &options.image;
    let format = image.format.info();
    let parent = job.target.parent().unwrap_or_else(|| Path::new("."));
    let extension = job
        .target
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("img");
    let target_temp = TempPath::new(temp_path_in(parent, extension));

    // ImageMagick cannot decode AVIF in every build. FFmpeg can, so normalize AVIF
    // inputs to an intermediate PNG before the regular image path.
    let decoded_avif = if is_avif(&job.source) {
        require_tool("ffmpeg", "FFmpeg is required to read AVIF images.")?;
        let decoded = TempPath::new(temp_path_in(parent, "png"));
        let mut command = Command::new("ffmpeg");
        command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"]);
        command.arg(&job.source);
        command.args(["-frames:v", "1", "-pix_fmt", "rgba"]);
        command.arg(decoded.path());

        let run = run_command(command, cancel)?;
        if run.cancelled {
            return Err(CANCELLED_MESSAGE.to_string());
        }
        if !run.success {
            return Err(tool_error("ffmpeg", &run.stderr, run.code));
        }
        Some(decoded)
    } else {
        None
    };

    let input = decoded_avif
        .as_ref()
        .map(TempPath::path)
        .unwrap_or(job.source.as_path());

    match format.kind {
        ImageFormatKind::Avif => {
            let quality = clamp_image_quality(image.quality);
            if avifenc_usable() && on_path("magick") {
                let preprocessed = TempPath::new(temp_path_in(parent, "png"));
                let preprocess = build_magick_preprocess_command(
                    input,
                    preprocessed.path(),
                    image.max_edge,
                    options.strip_metadata,
                );
                let run = run_command(preprocess, cancel)?;
                if run.cancelled {
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                if !run.success {
                    return Err(tool_error("magick", &run.stderr, run.code));
                }

                let _ = sender.send(EngineEvent::Progress {
                    index,
                    fraction: Some(0.5),
                    speed: None,
                    fps: None,
                });

                let encode =
                    build_avifenc_command(preprocessed.path(), target_temp.path(), quality);
                let run = run_command(encode, cancel)?;
                if run.cancelled {
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                if !run.success {
                    return Err(tool_error("avifenc", &run.stderr, run.code));
                }
            } else {
                require_tool("ffmpeg", "FFmpeg is required to write AVIF images.")?;
                let command = build_avif_fallback_command(
                    input,
                    target_temp.path(),
                    quality,
                    image.max_edge,
                    options.strip_metadata,
                );
                let run = run_command(command, cancel)?;
                if run.cancelled {
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                if !run.success {
                    return Err(tool_error("ffmpeg", &run.stderr, run.code));
                }
            }
        }
        ImageFormatKind::Webp | ImageFormatKind::Jpeg | ImageFormatKind::Png => {
            require_tool(
                "magick",
                "ImageMagick 7 (`magick`) is required for image conversion.",
            )?;
            let quality = clamp_image_quality(image.quality);
            let command = build_magick_command(
                input,
                target_temp.path(),
                format,
                quality,
                image.max_edge,
                options.strip_metadata,
            );
            let run = run_command(command, cancel)?;
            if run.cancelled {
                return Err(CANCELLED_MESSAGE.to_string());
            }
            if !run.success {
                return Err(tool_error("magick", &run.stderr, run.code));
            }
        }
    }

    target_temp.persist(&job.target, job.options.overwrite)
}

fn ensure_safe_target(job: &Job) -> Result<(), String> {
    if same_file(&job.source, &job.target) {
        return Err(
            "refusing to overwrite the source file; choose another output folder".to_string(),
        );
    }
    if job.target.is_dir() {
        return Err("the output path is a directory".to_string());
    }
    if job.target.exists() && !job.options.overwrite {
        return Err(
            "the output appeared while the queue was running (overwrite is off)".to_string(),
        );
    }
    Ok(())
}

fn ensure_parent(target: &Path) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("could not create output folder {}: {err}", parent.display()))
}

fn require_tool(tool: &str, message: &str) -> Result<(), String> {
    if on_path(tool) {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn clamp_image_quality(quality: u8) -> u8 {
    quality.clamp(MIN_IMAGE_QUALITY, MAX_IMAGE_QUALITY)
}

struct VideoPipeline {
    before_input: Vec<String>,
    encoder_args: Vec<String>,
    filters: Vec<String>,
    pixel_format: Option<String>,
}

fn build_video_command_with_plan(
    job: &Job,
    info: &MediaInfo,
    plan: &StreamPlan,
    output: &Path,
) -> Result<Command, String> {
    build_video_command_internal(job, info, plan, output, None)
}

fn build_video_command_internal(
    job: &Job,
    info: &MediaInfo,
    plan: &StreamPlan,
    output: &Path,
    duration_limit: Option<Duration>,
) -> Result<Command, String> {
    let video = &job.options.video;
    let pipeline = build_video_pipeline(video, info)?;
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    command.args(&pipeline.before_input);
    command.arg("-i").arg(&job.source);
    command.arg("-map").arg(format!("0:{}", plan.video));
    if video.audio != AudioMode::Mute {
        for audio in &plan.audio {
            command.arg("-map").arg(format!("0:{}", audio.index));
        }
    }

    if !pipeline.filters.is_empty() {
        command.arg("-vf").arg(pipeline.filters.join(","));
    }

    command.args(["-c:v", &video.encoder]);
    command.args(&pipeline.encoder_args);
    if video.encoder.ends_with("_videotoolbox") {
        command.args(["-allow_sw", "0"]);
    }
    for (name, value) in &video.options {
        command.arg(format!("-{name}")).arg(value);
    }
    if let Some(pixel_format) = &pipeline.pixel_format {
        command.args(["-pix_fmt", pixel_format]);
    }

    if video.audio == AudioMode::Mute {
        command.arg("-an");
    } else if !plan.audio.is_empty() {
        match video.audio {
            AudioMode::Auto => {
                if matches!(video.container.as_str(), "webm" | "ogg") {
                    if plan
                        .audio
                        .iter()
                        .all(|audio| matches!(audio.codec.as_str(), "opus" | "vorbis"))
                    {
                        command.args(["-c:a", "copy"]);
                    } else {
                        command.args(["-c:a", "libopus", "-b:a", "160k"]);
                    }
                } else if plan.audio.iter().all(|audio| audio.codec == "aac") {
                    command.args(["-c:a", "copy"]);
                } else {
                    command.args(["-c:a", "aac", "-b:a", "256k"]);
                }
            }
            AudioMode::Aac256 => {
                command.args(["-c:a", "aac", "-b:a", "256k"]);
            }
            AudioMode::Opus160 => {
                command.args(["-c:a", "libopus", "-b:a", "160k"]);
            }
            AudioMode::Mute => {
                command.arg("-an");
            }
        }
    }

    if job.options.strip_metadata {
        command.args(["-map_metadata", "-1", "-map_chapters", "-1"]);
    } else {
        command.args(["-map_metadata", "0"]);
    }

    command.arg("-f").arg(&video.container);
    if matches!(video.container.as_str(), "mp4" | "mov" | "3gp") {
        command.args(["-movflags", "+faststart"]);
    }
    if let Some(duration) = duration_limit {
        command.args(["-t", &format!("{:.3}", duration.as_secs_f64())]);
    }
    command.args(["-progress", "pipe:1", "-nostats"]);
    command.arg(output);
    Ok(command)
}

pub fn validate_output_configuration(options: &EncodeOptions) -> Result<(), String> {
    let video = &options.video;
    let info = MediaInfo {
        width: Some(128),
        height: Some(128),
        pixel_format: Some("yuv420p".to_string()),
        ..MediaInfo::default()
    };
    let pipeline = build_video_pipeline(video, &info)?;
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    command.args(&pipeline.before_input);
    command.args([
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=128x128:r=5",
        "-t",
        "0.2",
        "-an",
    ]);
    if !pipeline.filters.is_empty() {
        command.arg("-vf").arg(pipeline.filters.join(","));
    }
    command.args(["-c:v", &video.encoder]);
    command.args(&pipeline.encoder_args);
    if video.encoder.ends_with("_videotoolbox") {
        command.args(["-allow_sw", "0"]);
    }
    for (name, value) in &video.options {
        command.arg(format!("-{name}")).arg(value);
    }
    if let Some(pixel_format) = &pipeline.pixel_format {
        command.args(["-pix_fmt", pixel_format]);
    }
    command.arg("-f").arg(&video.container);

    let output = temp_path_in(&env::temp_dir(), &video.container_extension);
    command.arg(&output);
    let result = capture_with_timeout(&mut command, Duration::from_secs(30));
    let _ = fs::remove_file(&output);
    let capture = result.map_err(|err| format!("could not start ffmpeg: {err}"))?;
    if capture.timed_out {
        return Err("the output configuration preflight timed out".to_string());
    }
    if !capture.success {
        return Err(format!(
            "the selected output configuration is not supported: {}",
            tool_error("ffmpeg", &capture.stderr, capture.code)
        ));
    }
    Ok(())
}

pub fn preflight_video_job(job: &Job, capabilities: &Capabilities) -> Result<Vec<String>, String> {
    let mut info = probe(&job.source)?;
    let plan = plan_video_streams(&info, &job.options.video, capabilities)?;
    info.select_video(plan.video)?;
    let extension = job
        .target
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp4");
    let output = temp_path_in(&env::temp_dir(), extension);
    let mut command =
        build_video_command_internal(job, &info, &plan, &output, Some(Duration::from_millis(200)))?;
    let result = capture_with_timeout(&mut command, Duration::from_secs(60));
    let _ = fs::remove_file(&output);
    let capture = result.map_err(|err| format!("could not start ffmpeg: {err}"))?;
    if capture.timed_out {
        return Err("the source preflight timed out".to_string());
    }
    if !capture.success {
        return Err(tool_error("ffmpeg", &capture.stderr, capture.code));
    }
    Ok(plan.warnings)
}

pub fn validate_avif_input(path: &Path) -> Result<(), String> {
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
            "-i",
        ])
        .arg(path)
        .args(["-frames:v", "1", "-f", "null", "-"]);
    let result = capture_with_timeout(&mut command, Duration::from_secs(30));
    let capture = result.map_err(|err| format!("could not start ffmpeg: {err}"))?;
    if capture.timed_out {
        return Err("the AVIF decode preflight timed out".to_string());
    }
    if !capture.success {
        return Err(tool_error("ffmpeg", &capture.stderr, capture.code));
    }
    Ok(())
}

#[cfg(test)]
fn build_video_command(job: &Job, info: &MediaInfo, output: &Path) -> Result<Command, String> {
    let capabilities = Capabilities::fixture();
    let plan = plan_video_streams(info, &job.options.video, &capabilities)?;
    let mut selected = info.clone();
    selected.select_video(plan.video)?;
    build_video_command_with_plan(job, &selected, &plan, output)
}

fn build_video_pipeline(video: &VideoConfig, info: &MediaInfo) -> Result<VideoPipeline, String> {
    let backend = Backend::from_encoder_name(&video.encoder);
    let device = video.device.as_ref();
    let mut pipeline = VideoPipeline {
        before_input: Vec::new(),
        encoder_args: Vec::new(),
        filters: Vec::new(),
        pixel_format: video.pixel_format.clone(),
    };

    match backend {
        Backend::Software => {
            apply_software_scale(video, &mut pipeline);
        }
        Backend::Nvenc => {
            let device = device.ok_or_else(|| "NVENC encoder requires a device".to_string())?;
            let numeric = device.id.parse::<u32>().ok();
            let context_needed = video.decode_hw || (video.scale_hw && video.max_edge.is_some());
            let mut location_hw = video.decode_hw;

            if context_needed {
                pipeline.before_input.push("-init_hw_device".to_string());
                pipeline.before_input.push(match numeric {
                    Some(index) => format!("cuda=mediamill_hw:{index}"),
                    None => "cuda=mediamill_hw".to_string(),
                });
                pipeline.before_input.push("-filter_hw_device".to_string());
                pipeline.before_input.push("mediamill_hw".to_string());
                if video.decode_hw {
                    pipeline.before_input.extend([
                        "-hwaccel".to_string(),
                        "cuda".to_string(),
                        "-hwaccel_device".to_string(),
                        "mediamill_hw".to_string(),
                        "-hwaccel_output_format".to_string(),
                        "cuda".to_string(),
                    ]);
                }
            }

            if let Some(max_edge) = video.max_edge {
                if video.scale_hw {
                    if !location_hw {
                        pipeline.filters.push(format!(
                            "format={},hwupload_cuda",
                            upload_pixel_format(info)
                        ));
                        location_hw = true;
                    }
                    pipeline
                        .filters
                        .push(hw_scale_filter("scale_cuda", max_edge));
                } else {
                    ensure_software_frames(&mut pipeline, &mut location_hw, info);
                    pipeline.filters.push(scale_filter(max_edge));
                }
            }

            if !location_hw {
                if let Some(index) = numeric {
                    pipeline
                        .encoder_args
                        .extend(["-gpu".to_string(), index.to_string()]);
                }
                pipeline.pixel_format = video.pixel_format.clone();
            } else {
                pipeline.pixel_format = None;
                pipeline.encoder_args.clear();
            }
        }
        Backend::Vaapi => {
            let device = device.ok_or_else(|| "VAAPI encoder requires a device".to_string())?;
            let mut location_hw = video.decode_hw;
            pipeline.before_input.push("-init_hw_device".to_string());
            pipeline.before_input.push(if device.id == "system" {
                "vaapi=mediamill_hw".to_string()
            } else {
                format!("vaapi=mediamill_hw:{}", device.id)
            });
            pipeline.before_input.push("-filter_hw_device".to_string());
            pipeline.before_input.push("mediamill_hw".to_string());

            if video.decode_hw {
                pipeline.before_input.extend([
                    "-hwaccel".to_string(),
                    "vaapi".to_string(),
                    "-hwaccel_device".to_string(),
                    "mediamill_hw".to_string(),
                    "-hwaccel_output_format".to_string(),
                    "vaapi".to_string(),
                ]);
            }

            if let Some(max_edge) = video.max_edge {
                if video.scale_hw {
                    if !location_hw {
                        pipeline
                            .filters
                            .push(format!("format={},hwupload", upload_pixel_format(info)));
                        location_hw = true;
                    }
                    pipeline
                        .filters
                        .push(hw_scale_filter("scale_vaapi", max_edge));
                } else {
                    ensure_software_frames(&mut pipeline, &mut location_hw, info);
                    pipeline.filters.push(scale_filter(max_edge));
                }
            }

            if !location_hw {
                pipeline
                    .filters
                    .push(format!("format={},hwupload", upload_pixel_format(info)));
            }
            pipeline.pixel_format = None;
        }
        Backend::Qsv => {
            let device = device.ok_or_else(|| "QSV encoder requires a device".to_string())?;
            if device.id != "system" {
                pipeline.before_input.push("-qsv_device".to_string());
                pipeline.before_input.push(device.id.clone());
            }
            apply_software_scale(video, &mut pipeline);
        }
        Backend::Amf => {
            let _device = device.ok_or_else(|| "AMF encoder requires a device".to_string())?;
            apply_software_scale(video, &mut pipeline);
        }
        Backend::VideoToolbox => {
            let _device =
                device.ok_or_else(|| "VideoToolbox encoder requires a device".to_string())?;
            apply_software_scale(video, &mut pipeline);
        }
        Backend::Vulkan => {
            let _device = device.ok_or_else(|| "Vulkan encoder requires a device".to_string())?;
            apply_software_scale(video, &mut pipeline);
            pipeline.before_input.push("-init_hw_device".to_string());
            pipeline
                .before_input
                .push("vulkan=mediamill_hw".to_string());
            pipeline.before_input.push("-filter_hw_device".to_string());
            pipeline.before_input.push("mediamill_hw".to_string());
            pipeline
                .filters
                .push(format!("format={},hwupload", upload_pixel_format(info)));
            pipeline.pixel_format = None;
        }
    }

    Ok(pipeline)
}

fn apply_software_scale(video: &VideoConfig, pipeline: &mut VideoPipeline) {
    if let Some(max_edge) = video.max_edge {
        pipeline.filters.push(scale_filter(max_edge));
    }
}

fn ensure_software_frames(pipeline: &mut VideoPipeline, location_hw: &mut bool, info: &MediaInfo) {
    if *location_hw {
        pipeline
            .filters
            .push(format!("hwdownload,format={}", upload_pixel_format(info)));
        *location_hw = false;
    }
}

fn upload_pixel_format(info: &MediaInfo) -> &'static str {
    let Some(format) = info.pixel_format.as_deref() else {
        return "nv12";
    };
    if format.contains("12") {
        "p012le"
    } else if format.contains("10") {
        "p010le"
    } else {
        "nv12"
    }
}

fn build_magick_command(
    input: &Path,
    output: &Path,
    format: &ImageFormatInfo,
    quality: u8,
    max_edge: Option<u32>,
    strip: bool,
) -> Command {
    let mut command = Command::new("magick");
    command.arg(first_frame_argument(input));
    command.arg("-auto-orient");

    if let Some(max_edge) = max_edge {
        command
            .arg("-resize")
            .arg(format!("{max_edge}x{max_edge}>"));
    }
    if strip {
        command.arg("-strip");
    }

    match format.kind {
        ImageFormatKind::Jpeg => {
            command.args(["-background", "white", "-alpha", "remove", "-alpha", "off"]);
            command.arg("-quality").arg(quality.to_string());
            command.args(["-sampling-factor", "4:2:0", "-interlace", "Plane"]);
        }
        ImageFormatKind::Webp => {
            command.arg("-quality").arg(quality.to_string());
            command.args(["-define", "webp:method=6"]);
        }
        ImageFormatKind::Png => {
            command.args(["-define", "png:compression-level=9"]);
        }
        ImageFormatKind::Avif => {}
    }

    command.arg(output);
    command
}

fn build_magick_preprocess_command(
    input: &Path,
    output: &Path,
    max_edge: Option<u32>,
    strip: bool,
) -> Command {
    let mut command = Command::new("magick");
    command.arg(first_frame_argument(input));
    command.arg("-auto-orient");
    if let Some(max_edge) = max_edge {
        command
            .arg("-resize")
            .arg(format!("{max_edge}x{max_edge}>"));
    }
    if strip {
        command.arg("-strip");
    }
    command.arg(output);
    command
}

fn build_avifenc_command(input: &Path, output: &Path, quality: u8) -> Command {
    let mut command = Command::new("avifenc");
    command.arg("-q").arg(quality.to_string());
    command.args(["-s", "6"]).arg(input).arg(output);
    command
}

fn build_avif_fallback_command(
    input: &Path,
    output: &Path,
    quality: u8,
    max_edge: Option<u32>,
    strip: bool,
) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"]);
    command.arg(input);
    command.args(["-map", "0:v:0", "-frames:v", "1"]);

    if let Some(max_edge) = max_edge {
        command.arg("-vf").arg(scale_filter(max_edge));
    }
    if strip {
        command.args(["-map_metadata", "-1"]);
    }

    let crf = avif_crf_from_quality(quality);
    command.args(["-c:v", "libsvtav1", "-preset", "6", "-crf"]);
    command.arg(crf.to_string());
    command.args(["-pix_fmt", "yuv420p", "-f", "avif"]);
    command.arg(output);
    command
}

fn scale_filter(max_edge: u32) -> String {
    format!(
        "scale='min(iw,{max_edge})':'min(ih,{max_edge})':\
         force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
    )
}

fn hw_scale_filter(filter: &str, max_edge: u32) -> String {
    format!(
        "{filter}=w='min(iw,{max_edge})':h='min(ih,{max_edge})':\
         force_original_aspect_ratio=1:force_divisible_by=2"
    )
}

fn avif_crf_from_quality(quality: u8) -> u8 {
    let quality = clamp_image_quality(quality) as u16;
    (((100 - quality) * 63) / 100) as u8
}

fn first_frame_argument(input: &Path) -> OsString {
    let mut value = input.as_os_str().to_os_string();
    value.push("[0]");
    value
}

fn wait_for_child(
    child: &mut Child,
    cancel: &AtomicBool,
) -> Result<(Option<std::process::ExitStatus>, bool), String> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let status = child.wait().ok();
            return Ok((status, true));
        }

        match child.try_wait() {
            Ok(Some(status)) => return Ok((Some(status), false)),
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(err) => return Err(format!("could not wait for the encoder: {err}")),
        }
    }
}

struct ToolRun {
    success: bool,
    code: Option<i32>,
    cancelled: bool,
    stderr: String,
}

fn run_command(mut command: Command, cancel: &AtomicBool) -> Result<ToolRun, String> {
    let (log_path, log_file) = create_log_file()?;
    let log = TempPath::new(log_path);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));

    let mut child = command
        .spawn()
        .map_err(|err| format!("could not start the converter: {err}"))?;
    let (status, cancelled) = wait_for_child(&mut child, cancel)?;
    let stderr = fs::read_to_string(log.path()).unwrap_or_default();
    let _ = log;

    let (success, code) = match status {
        Some(status) => (status.success(), status.code()),
        None => (false, None),
    };

    Ok(ToolRun {
        success: !cancelled && success,
        code,
        cancelled,
        stderr,
    })
}

fn read_progress<R: std::io::Read>(
    stream: R,
    duration: Option<f64>,
    index: usize,
    sender: Sender<EngineEvent>,
) {
    let mut out_time: Option<f64> = None;
    let mut speed: Option<f64> = None;
    let mut fps: Option<f64> = None;

    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        let line = line.trim();

        if let Some(value) = line.strip_prefix("out_time_us=") {
            out_time = value.parse::<f64>().ok().map(|micros| micros / 1_000_000.0);
        } else if let Some(value) = line.strip_prefix("speed=") {
            speed = value
                .trim_end_matches('x')
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite());
        } else if let Some(value) = line.strip_prefix("fps=") {
            fps = value.parse::<f64>().ok().filter(|value| value.is_finite());
        } else if line.starts_with("progress=") {
            let fraction = match (duration, out_time) {
                (Some(duration), Some(out_time)) if duration > 0.0 => {
                    Some((out_time / duration).clamp(0.0, 1.0))
                }
                _ => None,
            };

            if sender
                .send(EngineEvent::Progress {
                    index,
                    fraction,
                    speed,
                    fps,
                })
                .is_err()
            {
                break;
            }
        }
    }
}

fn tool_error(tool: &str, stderr: &str, code: Option<i32>) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return match code {
            Some(code) => format!("{tool} exited with status {code}"),
            None => format!("{tool} did not finish successfully"),
        };
    }

    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let tail = if lines.len() > 4 {
        &lines[lines.len() - 4..]
    } else {
        &lines[..]
    };
    let mut message = tail.join(" | ");
    if message.chars().count() > 600 {
        message = message.chars().take(600).collect::<String>();
        message.push_str("...");
    }
    format!("{tool}: {message}")
}

fn create_log_file() -> Result<(PathBuf, File), String> {
    let path = temp_path_in(&env::temp_dir(), "log");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| format!("could not create a temporary log file: {err}"))?;
    Ok((path, file))
}

fn temp_path_in(dir: &Path, extension: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    dir.join(format!(
        ".mediamill-{}-{nanos:x}-{sequence}.{extension}",
        std::process::id()
    ))
}

struct TempPath {
    path: PathBuf,
}

impl TempPath {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn persist(mut self, target: &Path, overwrite: bool) -> Result<(), String> {
        if target.is_dir() {
            return Err("the output path is a directory".to_string());
        }
        if target.exists() && !overwrite {
            return Err("the output already exists (overwrite is off)".to_string());
        }

        #[cfg(windows)]
        if target.exists() {
            fs::remove_file(target)
                .map_err(|err| format!("could not replace the existing output: {err}"))?;
        }

        fs::rename(self.path(), target).map_err(|err| {
            format!(
                "could not move the finished file into {}: {err}",
                target.display()
            )
        })?;
        self.path = PathBuf::new();
        Ok(())
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::{Backend, Capabilities, PipelineDevice};
    use crate::config::ImageFormatKind;
    use crate::media::{AudioStreamInfo, MediaKind, VideoStreamInfo};
    use crate::plan::{EncodeOptions, Job};
    use std::path::PathBuf;

    fn job_for(kind: MediaKind, options: EncodeOptions) -> Job {
        Job {
            source: PathBuf::from("source.mp4"),
            target: PathBuf::from("output.mp4"),
            kind,
            options,
        }
    }

    fn video_job() -> Job {
        let options = EncodeOptions::initial(&Capabilities::fixture());
        job_for(MediaKind::Video, options)
    }

    fn device(backend: Backend, id: &str) -> PipelineDevice {
        PipelineDevice {
            backend,
            id: id.to_string(),
            label: "Test device".to_string(),
            detail: "Test detail".to_string(),
        }
    }

    fn command_args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn contains_sequence(args: &[String], sequence: &[&str]) -> bool {
        args.windows(sequence.len()).any(|window| {
            window
                .iter()
                .zip(sequence)
                .all(|(arg, expected)| arg == expected)
        })
    }

    fn info_with_audio(codecs: &[&str]) -> MediaInfo {
        MediaInfo {
            duration: Some(10.0),
            audio_codecs: codecs.iter().map(|codec| codec.to_string()).collect(),
            video_codec: Some("av1".to_string()),
            width: Some(1920),
            height: Some(1080),
            pixel_format: Some("yuv420p".to_string()),
            video_streams: vec![VideoStreamInfo {
                index: 0,
                codec: "av1".to_string(),
                width: 1920,
                height: 1080,
                pixel_format: Some("yuv420p".to_string()),
                default: true,
                attached_pic: false,
            }],
            audio_streams: codecs
                .iter()
                .enumerate()
                .map(|(offset, codec)| AudioStreamInfo {
                    index: offset + 1,
                    codec: (*codec).to_string(),
                    channels: 2,
                    default: offset == 0,
                })
                .collect(),
            ..MediaInfo::default()
        }
    }

    #[test]
    fn software_encoder_passes_ffmpeg_options_and_pixel_format() {
        let mut job = video_job();
        job.options
            .video
            .options
            .insert("preset".to_string(), "8".to_string());
        job.options
            .video
            .options
            .insert("crf".to_string(), "24".to_string());
        job.options.video.pixel_format = Some("yuv420p10le".to_string());
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "libsvtav1"]));
        assert!(contains_sequence(&args, &["-crf", "24"]));
        assert!(contains_sequence(&args, &["-preset", "8"]));
        assert!(contains_sequence(&args, &["-pix_fmt", "yuv420p10le"]));
        assert!(contains_sequence(&args, &["-c:a", "copy"]));
        assert!(contains_sequence(&args, &["-progress", "pipe:1"]));
        assert!(!args.iter().any(|arg| arg == "-vf"));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
        assert_eq!(args.last().unwrap(), "out.mp4");
    }

    #[test]
    fn non_aac_audio_is_transcoded_unless_muted() {
        let info = info_with_audio(&["opus"]);
        let mut job = video_job();
        let command = build_video_command(&job, &info, Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:a", "aac", "-b:a", "256k"]));
        assert!(!contains_sequence(&args, &["-c:a", "copy"]));

        job.options.video.audio = AudioMode::Mute;
        let command = build_video_command(&job, &info, Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(args.iter().any(|arg| arg == "-an"));
    }

    #[test]
    fn webm_auto_audio_uses_opus_for_non_opus_sources() {
        let mut job = video_job();
        job.options.video.container = "webm".to_string();
        job.options.video.container_extension = "webm".to_string();
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.webm")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-c:a", "libopus", "-b:a", "160k"]
        ));
        assert!(contains_sequence(&args, &["-f", "webm"]));
        assert!(!args.iter().any(|arg| arg == "-movflags"));
    }

    #[test]
    fn explicit_opus_mode_is_passed_through() {
        let mut job = video_job();
        job.options.video.audio = AudioMode::Opus160;
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-c:a", "libopus", "-b:a", "160k"]
        ));
    }

    #[test]
    fn software_scaling_and_metadata_stripping_are_optional() {
        let mut job = video_job();
        job.options.video.max_edge = Some(1080);
        job.options.strip_metadata = true;
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "scale='min(iw,1080)':'min(ih,1080)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
            ]
        ));
        assert!(contains_sequence(&args, &["-map_metadata", "-1"]));
    }

    #[test]
    fn nvenc_request_uses_device_and_encoder_native_options() {
        let mut job = video_job();
        job.options.video.encoder = "av1_nvenc".to_string();
        job.options.video.device = Some(device(Backend::Nvenc, "0"));
        job.options
            .video
            .options
            .insert("rc".to_string(), "vbr".to_string());
        job.options
            .video
            .options
            .insert("cq".to_string(), "19".to_string());
        job.options.video.pixel_format = Some("p010le".to_string());
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "av1_nvenc"]));
        assert!(contains_sequence(&args, &["-gpu", "0"]));
        assert!(contains_sequence(&args, &["-rc", "vbr"]));
        assert!(contains_sequence(&args, &["-cq", "19"]));
        assert!(contains_sequence(&args, &["-pix_fmt", "p010le"]));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
        assert!(!args.iter().any(|arg| arg == "-vf"));
    }

    #[test]
    fn nvenc_hardware_decode_and_scale_stay_on_one_device() {
        let mut job = video_job();
        job.options.video.encoder = "av1_nvenc".to_string();
        job.options.video.device = Some(device(Backend::Nvenc, "0"));
        job.options.video.decode_hw = true;
        job.options.video.scale_hw = true;
        job.options.video.max_edge = Some(1080);
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-init_hw_device", "cuda=mediamill_hw:0"]
        ));
        assert!(contains_sequence(
            &args,
            &["-filter_hw_device", "mediamill_hw"]
        ));
        assert!(contains_sequence(&args, &["-hwaccel", "cuda"]));
        assert!(contains_sequence(
            &args,
            &["-hwaccel_device", "mediamill_hw"]
        ));
        assert!(contains_sequence(
            &args,
            &["-hwaccel_output_format", "cuda"]
        ));
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "scale_cuda=w='min(iw,1080)':h='min(ih,1080)':force_original_aspect_ratio=1:force_divisible_by=2"
            ]
        ));
        assert!(!args.iter().any(|arg| arg == "-gpu"));
        assert!(!args.iter().any(|arg| arg == "-pix_fmt"));
    }

    #[test]
    fn nvenc_software_decode_can_upload_for_hardware_scaling() {
        let mut job = video_job();
        job.options.video.encoder = "av1_nvenc".to_string();
        job.options.video.device = Some(device(Backend::Nvenc, "0"));
        job.options.video.scale_hw = true;
        job.options.video.max_edge = Some(720);
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-init_hw_device", "cuda=mediamill_hw:0"]
        ));
        assert!(contains_sequence(
            &args,
            &["-filter_hw_device", "mediamill_hw"]
        ));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "format=nv12,hwupload_cuda,scale_cuda=w='min(iw,720)':h='min(ih,720)':force_original_aspect_ratio=1:force_divisible_by=2"
            ]
        ));
        assert!(!args.iter().any(|arg| arg == "-gpu"));
    }

    #[test]
    fn nvenc_hardware_decode_with_software_scale_downloads_explicitly() {
        let mut job = video_job();
        job.options.video.encoder = "av1_nvenc".to_string();
        job.options.video.device = Some(device(Backend::Nvenc, "0"));
        job.options.video.decode_hw = true;
        job.options.video.scale_hw = false;
        job.options.video.max_edge = Some(720);
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "hwdownload,format=nv12,scale='min(iw,720)':'min(ih,720)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
            ]
        ));
        assert!(contains_sequence(&args, &["-gpu", "0"]));
    }

    #[test]
    fn vaapi_encode_uploads_software_frames() {
        let mut job = video_job();
        job.options.video.encoder = "av1_vaapi".to_string();
        job.options.video.device = Some(device(Backend::Vaapi, "/dev/dri/renderD129"));
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-init_hw_device", "vaapi=mediamill_hw:/dev/dri/renderD129"]
        ));
        assert!(contains_sequence(
            &args,
            &["-filter_hw_device", "mediamill_hw"]
        ));
        assert!(contains_sequence(&args, &["-vf", "format=nv12,hwupload"]));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
    }

    #[test]
    fn vaapi_hardware_decode_and_scale_use_one_device() {
        let mut job = video_job();
        job.options.video.encoder = "av1_vaapi".to_string();
        job.options.video.device = Some(device(Backend::Vaapi, "/dev/dri/renderD129"));
        job.options.video.decode_hw = true;
        job.options.video.scale_hw = true;
        job.options.video.max_edge = Some(1080);
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-hwaccel", "vaapi"]));
        assert!(contains_sequence(
            &args,
            &["-hwaccel_device", "mediamill_hw"]
        ));
        assert!(contains_sequence(
            &args,
            &["-hwaccel_output_format", "vaapi"]
        ));
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "scale_vaapi=w='min(iw,1080)':h='min(ih,1080)':force_original_aspect_ratio=1:force_divisible_by=2"
            ]
        ));
    }

    #[test]
    fn videotoolbox_disables_software_fallback() {
        let mut job = video_job();
        job.options.video.encoder = "h264_videotoolbox".to_string();
        job.options.video.device = Some(device(Backend::VideoToolbox, "system"));
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "h264_videotoolbox"]));
        assert!(contains_sequence(&args, &["-allow_sw", "0"]));
    }

    #[test]
    fn qsv_encoder_selects_a_render_node() {
        let mut job = video_job();
        job.options.video.encoder = "h264_qsv".to_string();
        job.options.video.device = Some(device(Backend::Qsv, "/dev/dri/renderD128"));
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "h264_qsv"]));
        assert!(contains_sequence(
            &args,
            &["-qsv_device", "/dev/dri/renderD128"]
        ));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
    }

    #[test]
    fn amf_encoder_uses_software_frames_and_pixel_format() {
        let mut job = video_job();
        job.options.video.encoder = "h264_amf".to_string();
        job.options.video.device = Some(device(Backend::Amf, "system"));
        job.options.video.pixel_format = Some("nv12".to_string());
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "h264_amf"]));
        assert!(contains_sequence(&args, &["-pix_fmt", "nv12"]));
        assert!(!args.iter().any(|arg| arg == "-init_hw_device"));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
    }

    #[test]
    fn vulkan_encoder_uploads_software_frames() {
        let mut job = video_job();
        job.options.video.encoder = "av1_vulkan".to_string();
        job.options.video.device = Some(device(Backend::Vulkan, "system"));
        job.options.video.max_edge = Some(720);
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:v", "av1_vulkan"]));
        assert!(contains_sequence(
            &args,
            &["-init_hw_device", "vulkan=mediamill_hw"]
        ));
        assert!(contains_sequence(
            &args,
            &["-filter_hw_device", "mediamill_hw"]
        ));
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "scale='min(iw,720)':'min(ih,720)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,format=nv12,hwupload"
            ]
        ));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"));
    }

    #[test]
    fn container_controls_muxer_and_faststart() {
        let mut job = video_job();
        job.options.video.container = "matroska".to_string();
        job.options.video.container_extension = "mkv".to_string();
        let command =
            build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mkv")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-f", "matroska"]));
        assert!(!args.iter().any(|arg| arg == "-movflags"));
    }

    #[test]
    fn drops_undecodable_audio_and_maps_only_selected_streams() {
        let capabilities = Capabilities::fixture();
        let info = MediaInfo {
            duration: Some(10.0),
            video_codec: Some("av1".to_string()),
            width: Some(1920),
            height: Some(1080),
            pixel_format: Some("yuv420p".to_string()),
            audio_codecs: vec!["aac".to_string(), "apple_apac".to_string()],
            video_streams: vec![VideoStreamInfo {
                index: 0,
                codec: "av1".to_string(),
                width: 1920,
                height: 1080,
                pixel_format: Some("yuv420p".to_string()),
                default: true,
                attached_pic: false,
            }],
            audio_streams: vec![
                AudioStreamInfo {
                    index: 1,
                    codec: "aac".to_string(),
                    channels: 2,
                    default: true,
                },
                AudioStreamInfo {
                    index: 2,
                    codec: "apple_apac".to_string(),
                    channels: 4,
                    default: false,
                },
            ],
            ..MediaInfo::default()
        };
        let job = video_job();
        let plan = plan_video_streams(&info, &job.options.video, &capabilities).unwrap();
        assert_eq!(plan.video, 0);
        assert_eq!(plan.audio.len(), 1);
        assert_eq!(plan.audio[0].codec, "aac");
        assert!(plan.warnings[0].contains("apple_apac"));

        let mut selected = info;
        selected.select_video(plan.video).unwrap();
        let command =
            build_video_command_with_plan(&job, &selected, &plan, Path::new("out.mp4")).unwrap();
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-map", "0:0"]));
        assert!(contains_sequence(&args, &["-map", "0:1"]));
        assert!(!args.iter().any(|arg| arg == "0:2"));
        assert!(!args.iter().any(|arg| arg == "0:a?"));
        assert!(contains_sequence(&args, &["-c:a", "copy"]));
    }

    #[test]
    fn magick_formats_use_their_quality_and_format_options() {
        let jpeg = ImageFormatKind::Jpeg.info();
        let command = build_magick_command(
            Path::new("in.png"),
            Path::new("out.jpg"),
            jpeg,
            80,
            Some(1200),
            true,
        );
        let args = command_args(&command);
        assert!(args[0].ends_with("in.png[0]"));
        assert!(contains_sequence(&args, &["-auto-orient"]));
        assert!(contains_sequence(&args, &["-resize", "1200x1200>"]));
        assert!(args.iter().any(|arg| arg == "-strip"));
        assert!(contains_sequence(&args, &["-quality", "80"]));
        assert!(contains_sequence(&args, &["-background", "white"]));
        assert!(contains_sequence(&args, &["-sampling-factor", "4:2:0"]));

        let webp = ImageFormatKind::Webp.info();
        let command = build_magick_command(
            Path::new("in.jpg"),
            Path::new("out.webp"),
            webp,
            82,
            None,
            false,
        );
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-quality", "82"]));
        assert!(contains_sequence(&args, &["-define", "webp:method=6"]));
        assert!(!args.iter().any(|arg| arg == "-resize"));

        let png = ImageFormatKind::Png.info();
        let command = build_magick_command(
            Path::new("in.webp"),
            Path::new("out.png"),
            png,
            10,
            None,
            false,
        );
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-define", "png:compression-level=9"]
        ));
        assert!(!args.iter().any(|arg| arg == "-quality"));
    }

    #[test]
    fn avif_fallback_uses_a_reasonable_crf() {
        assert_eq!(avif_crf_from_quality(100), 0);
        assert_eq!(avif_crf_from_quality(60), 25);
        assert_eq!(avif_crf_from_quality(1), 62);
        let command = build_avif_fallback_command(
            Path::new("in.jpg"),
            Path::new("out.avif"),
            60,
            Some(1600),
            true,
        );
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &["-c:v", "libsvtav1", "-preset", "6", "-crf", "25"]
        ));
        assert!(contains_sequence(&args, &["-f", "avif"]));
        assert!(contains_sequence(&args, &["-map_metadata", "-1"]));
        assert!(contains_sequence(
            &args,
            &[
                "-vf",
                "scale='min(iw,1600)':'min(ih,1600)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
            ]
        ));
    }

    #[test]
    fn avifenc_command_uses_requested_quality() {
        let command = build_avifenc_command(Path::new("pre.png"), Path::new("out.avif"), 64);
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-q", "64", "-s", "6"]));
        assert_eq!(args.last().unwrap(), "out.avif");
    }

    #[test]
    fn temporary_paths_are_hidden_and_keep_their_extension() {
        let path = temp_path_in(Path::new("."), "mp4");
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".mediamill-")
        );
        assert_eq!(path.extension().unwrap(), "mp4");
    }
}

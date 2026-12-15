//! Command construction and the background batch runner.

use crate::media::{MediaInfo, MediaKind, is_avif, probe};
use crate::plan::{AudioMode, Job, MAX_CRF, MAX_IMAGE_QUALITY, MIN_IMAGE_QUALITY, same_file};
use crate::profiles::{ImageProfile, ImageProfileKind};
use crate::tools::on_path;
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
    pub fn start(jobs: Vec<Job>) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let join = thread::spawn(move || run_batch(jobs, sender, worker_cancel));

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

fn run_batch(jobs: Vec<Job>, sender: Sender<EngineEvent>, cancel: Arc<AtomicBool>) {
    let mut cancelled = false;

    for (index, job) in jobs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        let _ = sender.send(EngineEvent::JobStarted { index });
        let outcome = encode_job(job, index, &sender, &cancel);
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
    sender: &Sender<EngineEvent>,
    cancel: &AtomicBool,
) -> JobOutcome {
    let started = Instant::now();
    let input_bytes = fs::metadata(&job.source).map(|m| m.len()).unwrap_or(0);

    let result = if cancel.load(Ordering::Relaxed) {
        Err(CANCELLED_MESSAGE.to_string())
    } else {
        match job.kind {
            MediaKind::Video => encode_video(job, index, sender, cancel),
            MediaKind::Image => encode_image(job, index, sender, cancel),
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
    }
}

fn encode_video(
    job: &Job,
    index: usize,
    sender: &Sender<EngineEvent>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    require_tool("ffmpeg", "FFmpeg is required for video conversion.")?;
    require_tool("ffprobe", "ffprobe is required to inspect video files.")?;

    ensure_safe_target(job)?;
    ensure_parent(&job.target)?;

    let info = probe(&job.source)?;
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

    let mut command = build_video_command(job, &info, output_temp.path());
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

    output_temp.persist(&job.target, job.options.overwrite)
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
    let profile = options.image_profile;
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

    match profile.kind {
        ImageProfileKind::Avif => {
            let quality = clamp_image_quality(options.image_quality);
            if on_path("avifenc") && on_path("magick") {
                let preprocessed = TempPath::new(temp_path_in(parent, "png"));
                let preprocess = build_magick_preprocess_command(
                    input,
                    preprocessed.path(),
                    options.image_max_edge,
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
                    options.image_max_edge,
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
        ImageProfileKind::Webp | ImageProfileKind::Jpeg | ImageProfileKind::Png => {
            require_tool(
                "magick",
                "ImageMagick 7 (`magick`) is required for image conversion.",
            )?;
            let quality = clamp_image_quality(options.image_quality);
            let command = build_magick_command(
                input,
                target_temp.path(),
                &profile,
                quality,
                options.image_max_edge,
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

fn build_video_command(job: &Job, info: &MediaInfo, output: &Path) -> Command {
    let options = &job.options;
    let profile = options.video_profile;
    let crf = options.video_crf.min(MAX_CRF);
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"]);
    command.arg(&job.source);
    command.args(["-map", "0:v:0", "-map", "0:a?"]);

    if let Some(max_edge) = options.video_max_edge {
        command.arg("-vf").arg(scale_filter(max_edge));
    }

    command.args(["-c:v", profile.codec, "-preset", profile.preset, "-crf"]);
    command.arg(crf.to_string());
    command.args(["-pix_fmt", profile.pixel_format]);
    command.args(profile.extra_args);

    if !info.audio_codecs.is_empty() {
        match options.audio {
            AudioMode::Auto => {
                if info.audio_codecs.iter().all(|codec| codec == "aac") {
                    command.args(["-c:a", "copy"]);
                } else {
                    command.args(["-c:a", "aac", "-b:a", "256k"]);
                }
            }
            AudioMode::Aac256 => {
                command.args(["-c:a", "aac", "-b:a", "256k"]);
            }
            AudioMode::Mute => {
                command.arg("-an");
            }
        }
    } else if options.audio == AudioMode::Mute {
        command.arg("-an");
    }

    if options.strip_metadata {
        command.args(["-map_metadata", "-1", "-map_chapters", "-1"]);
    } else {
        command.args(["-map_metadata", "0"]);
    }

    command.args(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"]);
    command.arg(output);
    command
}

fn build_magick_command(
    input: &Path,
    output: &Path,
    profile: &ImageProfile,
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

    match profile.kind {
        ImageProfileKind::Jpeg => {
            command.args(["-background", "white", "-alpha", "remove", "-alpha", "off"]);
            command.arg("-quality").arg(quality.to_string());
            command.args(["-sampling-factor", "4:2:0", "-interlace", "Plane"]);
        }
        ImageProfileKind::Webp => {
            command.arg("-quality").arg(quality.to_string());
            command.args(["-define", "webp:method=6"]);
        }
        ImageProfileKind::Png => {
            command.args(["-define", "png:compression-level=9"]);
        }
        ImageProfileKind::Avif => {}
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
    use crate::media::MediaKind;
    use crate::plan::{EncodeOptions, Job};
    use crate::profiles::{IMAGE_PROFILES, VIDEO_PROFILES};
    use std::path::PathBuf;

    fn job_for(kind: MediaKind, options: EncodeOptions) -> Job {
        Job {
            source: PathBuf::from("source.mp4"),
            target: PathBuf::from("output.mp4"),
            kind,
            options,
        }
    }

    fn video_job(profile_index: usize) -> Job {
        let options = EncodeOptions {
            video_profile: VIDEO_PROFILES[profile_index],
            video_crf: VIDEO_PROFILES[profile_index].default_crf,
            ..EncodeOptions::default()
        };
        job_for(MediaKind::Video, options)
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
            ..MediaInfo::default()
        }
    }

    #[test]
    fn av1_archive_command_keeps_audio_and_sets_quality() {
        let command = build_video_command(
            &video_job(0),
            &info_with_audio(&["aac"]),
            Path::new("out.mp4"),
        );
        let args = command_args(&command);
        assert!(contains_sequence(
            &args,
            &[
                "-c:v",
                "libsvtav1",
                "-preset",
                "6",
                "-crf",
                "24",
                "-pix_fmt",
                "yuv420p10le"
            ]
        ));
        assert!(contains_sequence(&args, &["-svtav1-params", "tune=0"]));
        assert!(contains_sequence(&args, &["-c:a", "copy"]));
        assert!(contains_sequence(&args, &["-progress", "pipe:1"]));
        assert!(!args.iter().any(|arg| arg == "-vf"));
        assert_eq!(args.last().unwrap(), "out.mp4");
    }

    #[test]
    fn non_aac_audio_is_transcoded_unless_muted() {
        let info = info_with_audio(&["opus"]);
        let mut job = video_job(0);
        let command = build_video_command(&job, &info, Path::new("out.mp4"));
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-c:a", "aac", "-b:a", "256k"]));
        assert!(!contains_sequence(&args, &["-c:a", "copy"]));

        job.options.audio = AudioMode::Mute;
        let command = build_video_command(&job, &info, Path::new("out.mp4"));
        let args = command_args(&command);
        assert!(args.iter().any(|arg| arg == "-an"));
    }

    #[test]
    fn hevc_and_h264_commands_use_the_right_bit_depth() {
        let hevc = build_video_command(
            &video_job(2),
            &info_with_audio(&["aac"]),
            Path::new("out.mp4"),
        );
        let args = command_args(&hevc);
        assert!(args.iter().any(|arg| arg == "libx265"));
        assert!(args.iter().any(|arg| arg == "yuv420p10le"));
        assert!(contains_sequence(&args, &["-tag:v", "hvc1"]));

        let h264 = build_video_command(
            &video_job(3),
            &info_with_audio(&["aac"]),
            Path::new("out.mp4"),
        );
        let args = command_args(&h264);
        assert!(args.iter().any(|arg| arg == "libx264"));
        assert!(args.iter().any(|arg| arg == "yuv420p"));
        assert!(!args.iter().any(|arg| arg == "yuv420p10le"));
    }

    #[test]
    fn scaling_and_metadata_stripping_are_optional() {
        let mut job = video_job(0);
        job.options.video_max_edge = Some(1080);
        job.options.strip_metadata = true;
        job.options.overwrite = true;
        let command = build_video_command(&job, &info_with_audio(&["aac"]), Path::new("out.mp4"));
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
    fn magick_profiles_use_their_quality_and_format_options() {
        let jpeg = IMAGE_PROFILES[2];
        let command = build_magick_command(
            Path::new("in.png"),
            Path::new("out.jpg"),
            &jpeg,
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

        let webp = IMAGE_PROFILES[1];
        let command = build_magick_command(
            Path::new("in.jpg"),
            Path::new("out.webp"),
            &webp,
            82,
            None,
            false,
        );
        let args = command_args(&command);
        assert!(contains_sequence(&args, &["-quality", "82"]));
        assert!(contains_sequence(&args, &["-define", "webp:method=6"]));
        assert!(!args.iter().any(|arg| arg == "-resize"));

        let png = IMAGE_PROFILES[3];
        let command = build_magick_command(
            Path::new("in.webp"),
            Path::new("out.png"),
            &png,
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

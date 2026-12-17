//! End-to-end encoder checks. These need the external tools MediaMill uses.

use mediamill::capabilities::{Backend, Capabilities};
use mediamill::config::{IMAGE_FORMATS, ImageFormatKind};
use mediamill::engine::{Engine, EngineEvent, validate_avif_input, validate_output_configuration};
use mediamill::plan::{EncodeOptions, plan_jobs, plan_jobs_with_image_support};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tempfile::tempdir;

fn make_video(directory: &Path) -> std::path::PathBuf {
    let path = directory.join("sample.mp4");
    let path_string = path.to_string_lossy().into_owned();
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=24",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            &path_string,
        ])
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
    path
}

fn make_image(directory: &Path, name: &str, transparent: bool) -> std::path::PathBuf {
    let path = directory.join(name);
    let target = path.to_string_lossy().into_owned();
    let status = if transparent {
        Command::new("magick")
            .args([
                "-size",
                "160x120",
                "xc:none",
                "-fill",
                "#e4572e",
                "-draw",
                "circle 80,60 80,20",
                &target,
            ])
            .status()
            .expect("run magick")
    } else {
        Command::new("magick")
            .args(["-size", "320x240", "gradient:#102a43-#f0f4f8", &target])
            .status()
            .expect("run magick")
    };
    assert!(status.success());
    path
}

fn make_spatial_mov(directory: &Path) -> std::path::PathBuf {
    let destination = directory.join("spatial.MOV");
    let source = directory.join("spatial-source.mov");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=32x32:r=30:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000:duration=1",
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map",
            "2:a:0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a:0",
            "aac",
            "-c:a:1",
            "aac",
            "-disposition:a:0",
            "default",
            "-disposition:a:1",
            "0",
        ])
        .arg(&source)
        .status()
        .expect("run ffmpeg");
    assert!(
        status.success(),
        "could not create the spatial-audio fixture"
    );

    // First audio sample entry: report the fourcc as Apple APAC and remove
    // the AAC descriptor. FFmpeg recognizes the track as apple_apac but has
    // no decoder for it, matching an iPhone spatial recording.
    let mut data = fs::read(&source).unwrap();
    let mut starts = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = data[cursor..]
        .windows(4)
        .position(|window| window == b"stsd")
        .map(|index| cursor + index)
    {
        starts.push(found);
        cursor = found + 4;
    }
    let audio = starts[1];
    data[audio + 16..audio + 20].copy_from_slice(b"apac");
    let descriptor = data[audio..]
        .windows(4)
        .position(|window| window == b"esds")
        .map(|index| audio + index)
        .expect("audio esds descriptor");
    let size = u32::from_be_bytes(
        data[descriptor - 4..descriptor]
            .try_into()
            .expect("esds size"),
    ) as usize;
    let body = descriptor + 8;
    let end = descriptor - 4 + size;
    data[body..end].fill(0);
    fs::write(&destination, data).unwrap();
    fs::remove_file(&source).unwrap();
    destination
}

fn run_jobs(jobs: Vec<mediamill::plan::Job>) -> Vec<mediamill::engine::JobOutcome> {
    let engine = Engine::start(jobs, Capabilities::load());
    let mut outcomes = Vec::new();
    loop {
        let event = engine
            .events
            .recv_timeout(Duration::from_secs(120))
            .expect("engine event");
        match event {
            EngineEvent::JobFinished { outcome, .. } => outcomes.push(outcome),
            EngineEvent::BatchFinished { .. } => break,
            _ => {}
        }
    }
    engine.join();
    outcomes
}

#[test]
#[ignore = "requires ffmpeg, ffprobe, ImageMagick, and avifenc"]
fn encodes_video_and_images() {
    let temp = tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&output).unwrap();

    let video = make_video(&input);
    let opaque = make_image(&input, "opaque.png", false);
    let transparent = make_image(&input, "transparent.png", true);

    let capabilities = Capabilities::load();
    let mut options = EncodeOptions::initial(&capabilities);
    options.output_dir = output.to_string_lossy().into_owned();
    options.video.max_edge = Some(160);
    options.strip_metadata = true;
    let plan = plan_jobs(
        &[video.clone(), opaque.clone(), transparent.clone()],
        &options,
    );
    assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
    assert_eq!(plan.jobs.len(), 3);

    let outcomes = run_jobs(plan.jobs);
    assert_eq!(outcomes.len(), 3);
    for outcome in &outcomes {
        assert!(outcome.succeeded(), "{:?}", outcome.error);
        assert!(outcome.output_bytes > 0);
    }

    let produced: Vec<String> = fs::read_dir(&output)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(produced.contains(&"sample.mp4".to_string()), "{produced:?}");
    assert!(
        produced.contains(&"opaque.avif".to_string()),
        "{produced:?}"
    );
    assert!(
        produced.contains(&"transparent.avif".to_string()),
        "{produced:?}"
    );

    let video_output = output.join("sample.mp4");
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(&video_output)
        .output()
        .unwrap();
    assert!(probe.status.success());
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "160,120");
}

#[test]
#[ignore = "requires ffmpeg, ffprobe, ImageMagick, and avifenc"]
fn every_software_encoder_for_the_default_codec_and_image_format_encodes() {
    let temp = tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&output).unwrap();
    let video = make_video(&input);
    let image = make_image(&input, "opaque.png", false);
    let capabilities = Capabilities::load();
    let initial = EncodeOptions::initial(&capabilities);

    let encoders: Vec<String> = capabilities
        .encoders_for_codec(&initial.video.codec)
        .into_iter()
        .filter(|encoder| encoder.backend == Backend::Software)
        .map(|encoder| encoder.name.clone())
        .collect();
    for (index, encoder) in encoders.iter().enumerate() {
        let mut options = initial.clone();
        options.video.encoder = encoder.clone();
        options.video.device = None;
        options.video.decode_hw = false;
        options.video.scale_hw = false;
        options.video.options.clear();
        options.output_dir = output
            .join(format!("video-{index}"))
            .to_string_lossy()
            .into_owned();
        let plan = plan_jobs(std::slice::from_ref(&video), &options);
        assert_eq!(plan.jobs.len(), 1);
        let outcomes = run_jobs(plan.jobs);
        assert!(outcomes[0].succeeded(), "{:?}", outcomes[0].error);
    }

    for (index, format) in IMAGE_FORMATS.iter().enumerate() {
        let mut options = initial.clone();
        options.image.format = format.kind;
        options.image.quality = format.default_quality;
        options.output_dir = output
            .join(format!("image-{index}"))
            .to_string_lossy()
            .into_owned();
        let plan = plan_jobs(std::slice::from_ref(&image), &options);
        assert_eq!(plan.jobs.len(), 1);
        let outcomes = run_jobs(plan.jobs);
        assert!(outcomes[0].succeeded(), "{:?}", outcomes[0].error);
    }
}

#[test]
#[ignore = "requires ffmpeg, ffprobe, ImageMagick, avifenc, and all image input delegates"]
fn all_advertised_image_input_formats_encode() {
    let temp = tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&output).unwrap();
    let base = make_image(&input, "base.png", false);
    let capabilities = Capabilities::load();
    let mut options = EncodeOptions::initial(&capabilities);
    options.image.format = ImageFormatKind::Png;
    options.image.quality = ImageFormatKind::Png.info().default_quality;
    options.overwrite = true;

    for extension in ["bmp", "gif", "heic", "jpeg", "jxl", "png", "tiff", "webp"] {
        let source = input.join(format!("source-{extension}.{extension}"));
        let status = Command::new("magick")
            .arg(&base)
            .arg(&source)
            .status()
            .expect("run magick");
        assert!(status.success(), "could not create {extension} input");
    }
    let avif_source = input.join("source-avif.avif");
    let status = Command::new("avifenc")
        .args(["-q", "70"])
        .arg(&base)
        .arg(&avif_source)
        .status()
        .expect("run avifenc");
    assert!(status.success(), "could not create AVIF input");
    validate_avif_input(&avif_source).expect("AVIF decode preflight");

    let mut sources: Vec<_> = fs::read_dir(&input)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path != &base)
        .collect();
    sources.sort();
    assert_eq!(sources.len(), 9);

    for (index, source) in sources.into_iter().enumerate() {
        options.output_dir = output
            .join(format!("case-{index}"))
            .to_string_lossy()
            .into_owned();
        let plan = plan_jobs_with_image_support(
            std::slice::from_ref(&source),
            &options,
            &capabilities.image_support,
        );
        assert!(
            plan.skipped.is_empty(),
            "{} was skipped: {:?}",
            source.display(),
            plan.skipped
        );
        assert_eq!(plan.jobs.len(), 1);
        let outcomes = run_jobs(plan.jobs);
        assert!(
            outcomes[0].succeeded(),
            "{} failed: {:?}",
            source.display(),
            outcomes[0].error
        );
    }
}

#[test]
#[ignore = "requires ffmpeg and ffprobe"]
fn spatial_audio_without_a_decoder_is_skipped_not_fatal() {
    let temp = tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&output).unwrap();
    let source = make_spatial_mov(&input);

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&source)
        .output()
        .unwrap();
    assert!(probe.status.success());
    assert_eq!(
        String::from_utf8_lossy(&probe.stdout).trim(),
        "apple_apac\naac"
    );

    let capabilities = Capabilities::load();
    if capabilities.audio_decodable("apple_apac") {
        return;
    }
    let mut options = EncodeOptions::initial(&capabilities);
    options.output_dir = output.to_string_lossy().into_owned();
    let plan = plan_jobs(std::slice::from_ref(&source), &options);
    assert_eq!(plan.jobs.len(), 1, "{:?}", plan.skipped);
    let outcomes = run_jobs(plan.jobs);
    assert!(outcomes[0].succeeded(), "{:?}", outcomes[0].error);
    assert!(
        outcomes[0]
            .warnings
            .iter()
            .any(|warning| warning.contains("apple_apac")),
        "{:?}",
        outcomes[0].warnings
    );

    let produced = output.join("spatial.mp4");
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&produced)
        .output()
        .unwrap();
    assert!(probe.status.success());
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "aac");
}

#[test]
#[ignore = "requires ffmpeg"]
fn rejects_output_configurations_ffmpeg_cannot_mux() {
    let capabilities = Capabilities::load();
    let mut options = EncodeOptions::initial(&capabilities);
    assert!(validate_output_configuration(&options).is_ok());

    options.video.container = "webm".to_string();
    options.video.container_extension = "webm".to_string();
    options.video.encoder = "libx264".to_string();
    options.video.codec = "h264".to_string();
    let error = validate_output_configuration(&options).unwrap_err();
    assert!(error.contains("not supported"), "{error}");
}

//! End-to-end encoder checks. These need the external tools MediaMill uses.

use mediamill::engine::{Engine, EngineEvent};
use mediamill::plan::{EncodeOptions, plan_jobs};
use mediamill::profiles::{IMAGE_PROFILES, VIDEO_PROFILES};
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

fn run_jobs(jobs: Vec<mediamill::plan::Job>) -> Vec<mediamill::engine::JobOutcome> {
    let engine = Engine::start(jobs);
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

    let options = EncodeOptions {
        output_dir: output.to_string_lossy().into_owned(),
        video_max_edge: Some(160),
        strip_metadata: true,
        ..EncodeOptions::default()
    };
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
fn every_profile_can_encode_a_short_input() {
    let temp = tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&output).unwrap();
    let video = make_video(&input);
    let image = make_image(&input, "opaque.png", false);

    for (index, profile) in VIDEO_PROFILES.iter().enumerate() {
        let options = EncodeOptions {
            video_profile: *profile,
            video_crf: profile.default_crf,
            output_dir: output
                .join(format!("video-{index}"))
                .to_string_lossy()
                .into_owned(),
            ..EncodeOptions::default()
        };
        let plan = plan_jobs(std::slice::from_ref(&video), &options);
        assert_eq!(plan.jobs.len(), 1);
        let outcomes = run_jobs(plan.jobs);
        assert!(outcomes[0].succeeded(), "{:?}", outcomes[0].error);
    }

    for (index, profile) in IMAGE_PROFILES.iter().enumerate() {
        let options = EncodeOptions {
            image_profile: *profile,
            image_quality: profile.default_quality,
            output_dir: output
                .join(format!("image-{index}"))
                .to_string_lossy()
                .into_owned(),
            ..EncodeOptions::default()
        };
        let plan = plan_jobs(std::slice::from_ref(&image), &options);
        assert_eq!(plan.jobs.len(), 1);
        let outcomes = run_jobs(plan.jobs);
        assert!(outcomes[0].succeeded(), "{:?}", outcomes[0].error);
    }
}

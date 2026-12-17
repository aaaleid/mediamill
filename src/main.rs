use anyhow::{Context, Result, bail};
use clap::Parser;
use mediamill::app::{App, Screen};
use mediamill::capabilities::Capabilities;
use mediamill::codec_guidance;
use mediamill::image_support::FormatStatus;
use mediamill::media::media_kind;
use mediamill::tools::{Tools, version_line};
use mediamill::ui;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "mediamill",
    version,
    about = "A terminal UI for converting and compressing videos and images",
    long_about = "Browse a folder, select media, and encode it with FFmpeg and ImageMagick. \
        Outputs are written to a separate folder and existing files are skipped unless \
        --overwrite is used."
)]
struct Cli {
    /// File or folder to open. Defaults to the current directory.
    path: Option<PathBuf>,

    /// Output folder. Relative paths are created next to each source file.
    #[arg(long, default_value = "mediamill-output")]
    output: String,

    /// Replace existing output files. Source files are never overwritten.
    #[arg(long)]
    overwrite: bool,

    /// Remove metadata from outputs.
    #[arg(long)]
    strip_metadata: bool,

    /// Check external tools, print their versions, and exit.
    #[arg(long)]
    check: bool,

    /// Print the FFmpeg encoders, hardware devices, and containers MediaMill discovered.
    #[arg(long)]
    capabilities: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.check {
        run_check();
        return Ok(());
    }
    if cli.capabilities {
        run_capabilities();
        return Ok(());
    }

    let (start_dir, preselected) = resolve_start(cli.path.as_deref())
        .with_context(|| "could not resolve the starting path")?;
    let mut app = App::new(
        start_dir,
        preselected,
        cli.output,
        cli.overwrite,
        cli.strip_metadata,
    )
    .map_err(anyhow::Error::msg)?;

    let mut terminal = ratatui::init();
    let result = run_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

fn run_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        app.drain_engine();
        app.drain_scan();
        app.update_scan_ui();
        terminal.draw(|frame| ui::draw(frame, app))?;

        let timeout = if app.screen == Screen::Running || app.scan_active() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(250)
        };
        if crossterm::event::poll(timeout)? {
            let event = crossterm::event::read()?;
            app.handle_event(event);
        }

        if app.should_quit {
            break;
        }
    }
    Ok(())
}

fn run_capabilities() {
    let capabilities = Capabilities::load();
    println!("MediaMill capability report");
    println!();

    println!("Video encoders: {}", capabilities.encoders.len());
    for codec in capabilities.codecs() {
        let encoders = capabilities.encoders_for_codec(&codec);
        let description = capabilities
            .codec_info(&codec)
            .and_then(|info| info.long_name.as_deref())
            .unwrap_or("no FFmpeg description reported");
        println!(
            "  {} — {}",
            mediamill::capabilities::codec_label(&codec),
            description
        );
        if let Some(guidance) = codec_guidance::for_codec(&codec) {
            println!("    Best for (guidance): {}", guidance.best_for);
        }
        for encoder in encoders {
            println!(
                "    {:<28} {:<14} {}",
                encoder.name,
                encoder.backend.label(),
                encoder.description
            );
        }
    }

    println!();
    println!("Hardware devices:");
    if capabilities.devices.is_empty() {
        println!("  none discovered");
    } else {
        for device in &capabilities.devices {
            println!(
                "  {:<14} {:<16} {}",
                device.backend.label(),
                device.id,
                device.label
            );
            if !device.detail.is_empty() {
                println!("                 {}", device.detail);
            }
        }
    }

    println!();
    println!(
        "Hardware acceleration methods: {}",
        if capabilities.hwaccels.is_empty() {
            "none".to_string()
        } else {
            capabilities.hwaccels.join(", ")
        }
    );
    let hardware_filters: Vec<&str> = [
        "scale_cuda",
        "scale_vaapi",
        "scale_qsv",
        "vpp_amf",
        "scale_vulkan",
    ]
    .into_iter()
    .filter(|filter| capabilities.filters.contains(*filter))
    .collect();
    println!(
        "Hardware scaling filters detected: {}",
        if hardware_filters.is_empty() {
            "none".to_string()
        } else {
            hardware_filters.join(", ")
        }
    );
    println!("Hardware decode/scale stages wired in MediaMill: NVENC/CUDA, VAAPI");
    println!("Hardware encoding adapters: NVENC/CUDA, VAAPI, QSV, AMF, VideoToolbox, Vulkan");
    println!("Containers:");
    for container in &capabilities.containers {
        println!(
            "  {:<10} .{:<5} {}",
            container.muxer, container.extension, container.label
        );
    }

    print_image_support(&capabilities);

    if !capabilities.warnings.is_empty() {
        println!();
        println!("Warnings:");
        for warning in &capabilities.warnings {
            println!("  {warning}");
        }
    }
    println!();
    println!("Default encoder/device choices are stored under:");
    if let Some(directory) = std::env::var_os("MEDIAMILL_CONFIG_DIR") {
        println!(
            "  {}",
            PathBuf::from(directory).join("defaults.json").display()
        );
    } else if let Some(directory) = std::env::var_os("XDG_CONFIG_HOME") {
        println!(
            "  {}",
            PathBuf::from(directory)
                .join("mediamill/defaults.json")
                .display()
        );
    } else if let Some(home) = std::env::var_os("HOME") {
        println!(
            "  {}",
            PathBuf::from(home)
                .join(".config/mediamill/defaults.json")
                .display()
        );
    } else {
        println!("  unavailable (set XDG_CONFIG_HOME or HOME)");
    }
}

fn resolve_start(path: Option<&Path>) -> Result<(PathBuf, Option<PathBuf>)> {
    let target = match path {
        Some(path) => {
            if path.as_os_str().is_empty() {
                bail!("the starting path is empty");
            }
            path.to_path_buf()
        }
        None => std::env::current_dir().context("could not read the current directory")?,
    };

    let metadata =
        std::fs::metadata(&target).with_context(|| format!("cannot open {}", target.display()))?;
    if metadata.is_dir() {
        Ok((target, None))
    } else if metadata.is_file() {
        if media_kind(&target).is_none() {
            bail!("not a supported video or image: {}", target.display());
        }
        let parent = target
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        Ok((parent, Some(target)))
    } else {
        bail!("not a file or folder: {}", target.display());
    }
}

fn run_check() {
    let tools = Tools::detect();
    println!("MediaMill tool check");
    println!();

    let checks = [
        ("ffmpeg", "ffmpeg", tools.ffmpeg, "video + AVIF"),
        (
            "ffprobe",
            "ffprobe",
            tools.ffprobe,
            "video metadata + progress",
        ),
        ("ImageMagick", "magick", tools.magick, "image conversion"),
        (
            "avifenc",
            "avifenc",
            tools.avifenc,
            "AVIF images (optional)",
        ),
    ];

    for (label, binary, available, purpose) in checks {
        let version = available.then(|| version_line(binary)).flatten();
        let mark = if !available {
            "missing"
        } else if version.is_none() {
            "broken"
        } else {
            "ok"
        };
        println!("  {mark:<8} {label:<12} {purpose}");
        if let Some(version) = version {
            println!("           {version}");
        }
    }

    let capabilities = Capabilities::load();
    print_image_support(&capabilities);

    println!();
    if tools.ffmpeg && tools.ffprobe && tools.magick {
        if !capabilities
            .image_support
            .output_supported(mediamill::config::ImageFormatKind::Avif)
        {
            println!(
                "Core tools found, but AVIF output is unavailable; see the image support report."
            );
        } else if capabilities.image_support.avif_output_avifenc {
            println!("All tools found. AVIF image jobs will keep transparency.");
        } else {
            println!(
                "Core tools found. Without a working avifenc, AVIF images fall back to FFmpeg \
                 and transparency is not kept."
            );
        }
    } else {
        println!(
            "Some core tools are missing. Video jobs need ffmpeg + ffprobe; \
             image jobs need ImageMagick."
        );
    }
}

fn print_image_support(capabilities: &Capabilities) {
    let support = &capabilities.image_support;
    println!();
    println!("Image input support:");
    print_format_statuses(&support.input_status());
    println!();
    println!("Image output support:");
    print_format_statuses(&support.output_status());
    if let Some(error) = &support.magick_error {
        println!("  ImageMagick probe failed: {error}");
    }
    if support.avifenc_broken {
        println!("  avifenc is installed but cannot run; AVIF output uses the FFmpeg fallback.");
    }
}

fn print_format_statuses(statuses: &[FormatStatus]) {
    for status in statuses {
        let mark = if status.available { "ok" } else { "missing" };
        print!("  {mark:<8} {}", status.label);
        if let Some(hint) = &status.hint {
            print!(" — {hint}");
        }
        println!();
    }
}

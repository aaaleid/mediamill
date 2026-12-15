use anyhow::{Context, Result, bail};
use clap::Parser;
use mediamill::app::{App, Screen};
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
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.check {
        run_check();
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
        terminal.draw(|frame| ui::draw(frame, app))?;

        let timeout = if app.screen == Screen::Running {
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
        let mark = if available { "ok" } else { "missing" };
        println!("  {mark:<8} {label:<12} {purpose}");
        if available {
            if let Some(version) = version_line(binary) {
                println!("           {version}");
            }
        }
    }

    println!();
    if tools.ffmpeg && tools.ffprobe && tools.magick {
        if tools.avifenc {
            println!("All tools found. AVIF image jobs will keep transparency.");
        } else {
            println!(
                "Core tools found. Without avifenc, AVIF images fall back to FFmpeg \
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

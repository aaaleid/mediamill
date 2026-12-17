//! External program discovery.

use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static CAPTURE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    pub ffmpeg: bool,
    pub ffprobe: bool,
    pub magick: bool,
    pub avifenc: bool,
}

impl Tools {
    pub fn detect() -> Self {
        Self {
            ffmpeg: on_path("ffmpeg"),
            ffprobe: on_path("ffprobe"),
            magick: on_path("magick"),
            avifenc: on_path("avifenc"),
        }
    }

    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.ffmpeg {
            missing.push("ffmpeg");
        }
        if !self.ffprobe {
            missing.push("ffprobe");
        }
        if !self.magick {
            missing.push("magick (ImageMagick 7)");
        }
        if !self.avifenc {
            missing.push("avifenc (optional, for AVIF images)");
        }
        missing
    }
}

#[cfg(not(windows))]
pub fn on_path(tool: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path).any(|dir| executable(&dir.join(tool)))
}

#[cfg(windows)]
pub fn on_path(tool: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string());
    env::split_paths(&path).any(|dir| {
        executable(&dir.join(tool))
            || extensions
                .split(';')
                .filter(|ext| !ext.is_empty())
                .any(|ext| executable(&dir.join(format!("{tool}{ext}"))))
    })
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }

    #[cfg(not(unix))]
    {
        true
    }
}

/// First line of a tool's version output, for `mediamill --check`.
pub fn version_line(tool: &str) -> Option<String> {
    let argument = match tool {
        "ffmpeg" | "ffprobe" | "magick" => "-version",
        "avifenc" => "--version",
        _ => "--version",
    };

    let output = Command::new(tool)
        .arg(argument)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

/// Whether `avifenc` is present and responds to its version probe. A binary with
/// missing shared libraries is not usable even when it still exists on PATH.
pub fn avifenc_usable() -> bool {
    static USABLE: OnceLock<bool> = OnceLock::new();
    *USABLE.get_or_init(|| on_path("avifenc") && version_line("avifenc").is_some())
}

#[derive(Debug, Clone)]
pub struct CommandCapture {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Run a command while bounding how long the caller waits for it. The process is
/// killed on timeout. Output is captured through files so a full pipe cannot
/// deadlock the wait loop.
pub fn capture_with_timeout(
    command: &mut Command,
    timeout: Duration,
) -> std::io::Result<CommandCapture> {
    let (stdout_path, stdout_file) = capture_file("out")?;
    let mut cleanup = CaptureFiles {
        stdout_path: Some(stdout_path.clone()),
        stderr_path: None,
    };
    let (stderr_path, stderr_file) = match capture_file("err") {
        Ok(pair) => {
            cleanup.stderr_path = Some(pair.0.clone());
            pair
        }
        Err(error) => {
            let _ = cleanup.remove_files();
            return Err(error);
        }
    };

    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = cleanup.remove_files();
            return Err(err);
        }
    };

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut status = None;

    loop {
        match child.try_wait() {
            Ok(Some(finished)) => {
                status = Some(finished);
                break;
            }
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                return Err(err);
            }
        }

        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            if let Ok(Some(finished)) = child.try_wait() {
                status = Some(finished);
            }
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    let _ = cleanup.remove_files();

    Ok(CommandCapture {
        success: !timed_out && status.is_some_and(|status| status.success()),
        code: status.and_then(|status| status.code()),
        stdout,
        stderr,
        timed_out,
    })
}

struct CaptureFiles {
    stdout_path: Option<PathBuf>,
    stderr_path: Option<PathBuf>,
}

impl CaptureFiles {
    fn remove_files(&mut self) -> std::io::Result<()> {
        if let Some(path) = self.stdout_path.take() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = self.stderr_path.take() {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}

fn capture_file(extension: &str) -> std::io::Result<(PathBuf, File)> {
    let sequence = CAPTURE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let path = env::temp_dir().join(format!(
        ".mediamill-{}-{nanos:x}-{sequence}.{extension}",
        std::process::id()
    ));
    let file = File::create(&path)?;
    Ok((path, file))
}

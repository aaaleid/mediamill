//! External program discovery.

use std::env;
use std::path::Path;
use std::process::{Command, Stdio};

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

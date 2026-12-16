//! Recursive media discovery for folder-tree selection.

use crate::media::media_kind;
use crate::plan::output_dir_for;
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanProgress {
    pub directories: usize,
    pub media: usize,
    pub warnings: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    pub media: Vec<PathBuf>,
    pub directories: usize,
    pub warnings: usize,
    pub output_dirs_skipped: usize,
    pub symlinks_skipped: usize,
}

#[derive(Debug)]
pub enum ScanMessage {
    Progress(ScanProgress),
    Finished(Result<ScanOutcome, String>),
}

pub fn spawn_scan(
    root: PathBuf,
    show_hidden: bool,
    output_dir: String,
    cancel: Arc<AtomicBool>,
) -> Receiver<ScanMessage> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut last_progress = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let mut progress = |progress: ScanProgress| {
            if last_progress.elapsed() >= Duration::from_millis(100) {
                last_progress = Instant::now();
                let _ = sender.send(ScanMessage::Progress(progress));
            }
        };
        let result = scan_tree(&root, show_hidden, &output_dir, &cancel, &mut progress);
        let _ = sender.send(ScanMessage::Finished(result));
    });
    receiver
}

pub fn scan_tree(
    root: &Path,
    show_hidden: bool,
    output_dir: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ScanProgress),
) -> Result<ScanOutcome, String> {
    let metadata = fs::symlink_metadata(root)
        .map_err(|error| format!("could not read {}: {error}", root.display()))?;
    if metadata.file_type().is_symlink() {
        return Err("symlinked folders are not scanned recursively".to_string());
    }
    if !metadata.is_dir() {
        return Err(format!("{} is not a directory", root.display()));
    }

    let mut outcome = ScanOutcome::default();
    let mut outputs = HashSet::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("scan cancelled".to_string());
        }
        outcome.directories += 1;
        outputs.insert(lexical_normalize(&output_dir_for(
            output_dir,
            &directory.join("__mediamill_source__"),
        )));

        let reader = match fs::read_dir(&directory) {
            Ok(reader) => reader,
            Err(error) => {
                if directory == root {
                    return Err(format!("could not read {}: {error}", directory.display()));
                }
                outcome.warnings += 1;
                continue;
            }
        };

        let mut child_dirs = Vec::new();
        for entry in reader {
            if cancel.load(Ordering::Relaxed) {
                return Err("scan cancelled".to_string());
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    outcome.warnings += 1;
                    continue;
                }
            };
            if !show_hidden && entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    outcome.warnings += 1;
                    continue;
                }
            };
            if file_type.is_symlink() {
                outcome.symlinks_skipped += 1;
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                if outputs.contains(&path) {
                    outcome.output_dirs_skipped += 1;
                    continue;
                }
                child_dirs.push(path);
            } else if file_type.is_file() && media_kind(&path).is_some() {
                outcome.media.push(path);
            }
        }

        child_dirs.sort();
        for child in child_dirs.into_iter().rev() {
            stack.push(child);
        }
        progress(ScanProgress {
            directories: outcome.directories,
            media: outcome.media.len(),
            warnings: outcome.warnings,
        });
    }

    outcome.media.sort();
    progress(ScanProgress {
        directories: outcome.directories,
        media: outcome.media.len(),
        warnings: outcome.warnings,
    });
    Ok(outcome)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    fn write_media(path: &Path) {
        fs::write(path, b"media").unwrap();
    }

    fn scan(root: &Path, show_hidden: bool, output_dir: &str) -> ScanOutcome {
        scan_tree(
            root,
            show_hidden,
            output_dir,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap()
    }

    #[test]
    fn walks_mixed_media_and_skips_non_media() {
        let directory = tempdir().unwrap();
        let root = directory.path().join("media");
        fs::create_dir_all(root.join("nested")).unwrap();
        write_media(&root.join("clip.mp4"));
        write_media(&root.join("photo.jpg"));
        write_media(&root.join("nested").join("inside.png"));
        fs::write(root.join("notes.txt"), b"ignored").unwrap();

        let outcome = scan(&root, false, "mediamill-output");
        assert_eq!(
            outcome.media,
            vec![
                root.join("clip.mp4"),
                root.join("nested").join("inside.png"),
                root.join("photo.jpg"),
            ]
        );
        assert_eq!(outcome.directories, 2);
        assert_eq!(outcome.warnings, 0);
    }

    #[test]
    fn hidden_tree_is_optional() {
        let directory = tempdir().unwrap();
        write_media(&directory.path().join("visible.mp4"));
        write_media(&directory.path().join(".hidden.mp4"));
        fs::create_dir(directory.path().join(".private")).unwrap();
        write_media(&directory.path().join(".private").join("clip.mp4"));

        let visible = scan(directory.path(), false, "mediamill-output");
        assert_eq!(visible.media, vec![directory.path().join("visible.mp4")]);

        let all = scan(directory.path(), true, "mediamill-output");
        assert_eq!(
            all.media,
            vec![
                directory.path().join(".hidden.mp4"),
                directory.path().join(".private").join("clip.mp4"),
                directory.path().join("visible.mp4"),
            ]
        );
    }

    #[test]
    fn active_output_folders_are_not_selected() {
        let directory = tempdir().unwrap();
        let root = directory.path().join("media");
        fs::create_dir_all(root.join("out")).unwrap();
        fs::create_dir_all(root.join("nested").join("out")).unwrap();
        write_media(&root.join("clip.mp4"));
        write_media(&root.join("out").join("old.mp4"));
        write_media(&root.join("nested").join("out").join("old.png"));
        write_media(&root.join("nested").join("new.jpg"));

        let outcome = scan(&root, false, "out");
        assert!(outcome.media.contains(&root.join("clip.mp4")));
        assert!(outcome.media.contains(&root.join("nested").join("new.jpg")));
        assert!(!outcome.media.contains(&root.join("out").join("old.mp4")));
        assert!(
            !outcome
                .media
                .contains(&root.join("nested").join("out").join("old.png"))
        );
        assert_eq!(outcome.output_dirs_skipped, 2);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_files_and_directories_are_skipped() {
        use std::os::unix::fs::symlink;

        let directory = tempdir().unwrap();
        let root = directory.path().join("media");
        let outside = directory.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        write_media(&root.join("real.mp4"));
        write_media(&outside.join("outside.mp4"));
        symlink(root.join("real.mp4"), root.join("link.mp4")).unwrap();
        symlink(&outside, root.join("linked-folder")).unwrap();

        let outcome = scan(&root, false, "mediamill-output");
        assert_eq!(outcome.media, vec![root.join("real.mp4")]);
        assert_eq!(outcome.symlinks_skipped, 2);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_rejected_as_scan_roots() {
        use std::os::unix::fs::symlink;

        let directory = tempdir().unwrap();
        let target = directory.path().join("media");
        fs::create_dir(&target).unwrap();
        let link = directory.path().join("linked-media");
        symlink(&target, &link).unwrap();

        let error = scan_tree(
            &link,
            false,
            "mediamill-output",
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("symlinked folders"), "{error}");
    }

    #[test]
    fn rejects_missing_roots_and_cancellation() {
        let directory = tempdir().unwrap();
        let missing = directory.path().join("missing");
        assert!(
            scan_tree(
                &missing,
                false,
                "mediamill-output",
                &AtomicBool::new(false),
                &mut |_| {}
            )
            .is_err()
        );

        let cancel = AtomicBool::new(true);
        let error = scan_tree(
            directory.path(),
            false,
            "mediamill-output",
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("scan cancelled"), "{error}");
    }

    #[test]
    fn lexical_normalization_removes_parent_components() {
        assert_eq!(
            lexical_normalize(Path::new("/a/b/../out")),
            PathBuf::from("/a/out")
        );
    }
}

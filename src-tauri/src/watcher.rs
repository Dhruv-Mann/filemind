use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{new_debouncer, DebouncedEventKind, Debouncer};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::error::{AppError, AppResult};

/// Debounce window: a file must be quiet for this long before it is processed.
pub const DEBOUNCE_SECONDS: u64 = 4;

/// Temporary extensions to ignore (incomplete browser downloads / temp files)
const IGNORED_EXTENSIONS: &[&str] = &[
    "crdownload", "part", "partial", "tmp", "temp", "download", "opdownload", "!ut",
];

/// OS-managed files that must never be moved out of a folder.
const IGNORED_FILE_NAMES: &[&str] = &["desktop.ini", "thumbs.db", "ehthumbs.db", "icon\r"];

/// Suffixes browsers use for an in-progress download that sits next to its final name
/// (Firefox creates an empty `name.ext` placeholder plus `name.ext.part`).
const IN_PROGRESS_SIBLING_SUFFIXES: &[&str] = &[".part", ".crdownload", ".download", ".partial"];

/// Check if a path should never be touched by the organizer.
pub fn should_ignore(path: &Path) -> bool {
    let name = match path.file_name() {
        Some(n) => n.to_string_lossy().to_lowercase(),
        None => return true,
    };

    // Hidden dotfiles, Office lock files (~$report.docx) and editor backups (notes.txt~)
    if name.starts_with('.') || name.starts_with("~$") || name.ends_with('~') {
        return true;
    }

    if IGNORED_FILE_NAMES.contains(&name.as_str()) {
        return true;
    }

    if let Some(ext) = path.extension() {
        if IGNORED_EXTENSIONS.contains(&ext.to_string_lossy().to_lowercase().as_str()) {
            return true;
        }
    }

    if path.is_dir() {
        return true;
    }

    is_hidden_or_system(path)
}

#[cfg(windows)]
fn is_hidden_or_system(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    std::fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_hidden_or_system(_path: &Path) -> bool {
    false
}

/// True if the file still looks like an in-progress download (empty placeholder, or a
/// browser temp file for it still exists next to it).
pub fn is_download_in_progress(path: &Path) -> bool {
    if std::fs::metadata(path).map(|m| m.len() == 0).unwrap_or(true) {
        return true;
    }
    let as_str = path.as_os_str().to_string_lossy();
    IN_PROGRESS_SIBLING_SUFFIXES
        .iter()
        .any(|suffix| Path::new(&format!("{as_str}{suffix}")).exists())
}

/// Owns the OS watcher. Dropping it stops watching, closes the event channel and lets the
/// forwarding thread and the async consumer loop exit cleanly.
pub struct WatcherHandle {
    _debouncer: Debouncer<RecommendedWatcher>,
    pub path: PathBuf,
}

/// Start watching a directory (non-recursively) with a debouncer.
/// Returns the handle that keeps the watcher alive plus a receiver of settled file paths.
pub fn start_debounced_watcher(
    watch_path: PathBuf,
) -> AppResult<(WatcherHandle, mpsc::UnboundedReceiver<PathBuf>)> {
    if !watch_path.is_dir() {
        return Err(AppError::Watcher(format!(
            "Watch path does not exist or is not a directory: {}",
            watch_path.display()
        )));
    }

    let (async_tx, async_rx) = mpsc::unbounded_channel::<PathBuf>();
    let (sync_tx, sync_rx) = std::sync::mpsc::channel();

    let mut debouncer = new_debouncer(Duration::from_secs(DEBOUNCE_SECONDS), sync_tx)
        .map_err(|e| AppError::Watcher(format!("Failed to initialize debouncer: {}", e)))?;

    debouncer
        .watcher()
        .watch(&watch_path, RecursiveMode::NonRecursive)
        .map_err(|e| AppError::Watcher(format!("Failed to watch path {}: {}", watch_path.display(), e)))?;

    info!(
        path = %watch_path.display(),
        debounce_seconds = DEBOUNCE_SECONDS,
        "File watcher debouncer started successfully"
    );

    // Forward settled events to the async runtime. The loop ends when the debouncer (and
    // with it the sending half of `sync_rx`) is dropped, or when the async side goes away.
    std::thread::spawn(move || {
        for result in sync_rx {
            match result {
                Ok(events) => {
                    for event in events {
                        // AnyContinuous = the file is still being written; a final `Any`
                        // event follows once it has been quiet for the debounce window.
                        if event.kind != DebouncedEventKind::Any {
                            continue;
                        }
                        let path = event.path;
                        if should_ignore(&path) || !path.is_file() {
                            continue;
                        }
                        info!(path = %path.display(), "Debounced file change confirmed");
                        if async_tx.send(path).is_err() {
                            return;
                        }
                    }
                }
                Err(err) => {
                    error!(error = ?err, "File watcher debouncer error");
                }
            }
        }
    });

    Ok((
        WatcherHandle {
            _debouncer: debouncer,
            path: watch_path,
        },
        async_rx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_should_ignore_rules() {
        assert!(should_ignore(Path::new("/downloads/.DS_Store")));
        assert!(should_ignore(Path::new("/downloads/file.crdownload")));
        assert!(should_ignore(Path::new("/downloads/file.tmp")));
        assert!(should_ignore(Path::new("/downloads/file.part")));
        assert!(should_ignore(Path::new("/downloads/desktop.ini")));
        assert!(should_ignore(Path::new("/downloads/Desktop.INI")));
        assert!(should_ignore(Path::new("/downloads/~$report.docx")));
        assert!(should_ignore(Path::new("/downloads/notes.txt~")));
        assert!(!should_ignore(Path::new("/downloads/invoice.pdf")));
        assert!(!should_ignore(Path::new("/downloads/report.docx")));
    }

    #[test]
    fn test_in_progress_detection() {
        let dir = tempdir().unwrap();
        let placeholder = dir.path().join("movie.mp4");
        std::fs::write(&placeholder, "").unwrap();
        assert!(is_download_in_progress(&placeholder), "empty placeholder");

        std::fs::write(&placeholder, "data").unwrap();
        std::fs::write(dir.path().join("movie.mp4.part"), "partial").unwrap();
        assert!(is_download_in_progress(&placeholder), "sibling .part file");

        std::fs::remove_file(dir.path().join("movie.mp4.part")).unwrap();
        assert!(!is_download_in_progress(&placeholder));
    }
}

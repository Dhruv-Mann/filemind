use std::io;
use std::path::{Path, PathBuf};

/// Move a file, falling back to copy + delete when source and destination live on
/// different volumes. Never leaves two copies behind: if the original cannot be
/// removed after copying, the copy is deleted again and the error is returned.
pub fn move_file(source: &Path, destination: &Path) -> io::Result<()> {
    match std::fs::rename(source, destination) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
        Err(e) => return Err(e),
    }

    std::fs::copy(source, destination)?;
    if let Err(e) = std::fs::remove_file(source) {
        let _ = std::fs::remove_file(destination);
        return Err(e);
    }
    Ok(())
}

/// Return `dir/file_name`, or `dir/stem (N).ext` for the first N that does not exist yet.
/// Callers must serialize moves (the app does this through its processing semaphore),
/// because `std::fs::rename` silently replaces an existing destination file.
pub fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let as_path = Path::new(file_name);
    let stem = as_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let ext = as_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for n in 1..10_000u32 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }

    // Pathological case: thousands of collisions. Fall back to a UUID suffix.
    dir.join(format!("{stem} ({}){ext}", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn unique_path_never_returns_existing_file() {
        let dir = tempdir().unwrap();
        let first = unique_path(dir.path(), "a.txt");
        assert_eq!(first, dir.path().join("a.txt"));
        std::fs::write(&first, "1").unwrap();

        let second = unique_path(dir.path(), "a.txt");
        assert_eq!(second, dir.path().join("a (1).txt"));
        std::fs::write(&second, "2").unwrap();

        let third = unique_path(dir.path(), "a.txt");
        assert_eq!(third, dir.path().join("a (2).txt"));
    }

    #[test]
    fn move_file_moves_content() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src.txt");
        let dst = dir.path().join("dst.txt");
        std::fs::write(&src, "hello").unwrap();
        move_file(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(std::fs::read_to_string(dst).unwrap(), "hello");
    }
}

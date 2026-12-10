use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tracing::warn;

/// Must match `identifier` in tauri.conf.json so the GUI and the MCP server share data.
pub const APP_IDENTIFIER: &str = "com.filemind.organizer";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    watch_dir: Option<String>,
}

/// Per-user application data directory (same location Tauri's `app_data_dir()` resolves to).
pub fn app_data_dir() -> PathBuf {
    dirs::data_dir()
        .map(|d| d.join(APP_IDENTIFIER))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn ledger_path() -> PathBuf {
    app_data_dir().join("ledger.db")
}

fn read_settings() -> Settings {
    std::fs::read_to_string(app_data_dir().join(SETTINGS_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_watch_dir(dir: &Path) -> std::io::Result<()> {
    let data_dir = app_data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let settings = Settings {
        watch_dir: Some(dir.to_string_lossy().into_owned()),
    };
    let json = serde_json::to_string_pretty(&settings).map_err(std::io::Error::other)?;
    // Write-then-rename so a crash never leaves a truncated settings file.
    let tmp = data_dir.join(format!("{SETTINGS_FILE}.new"));
    std::fs::write(&tmp, json)?;
    std::fs::rename(tmp, data_dir.join(SETTINGS_FILE))
}

/// Folder to organize. Priority: `WATCH_DIR` env var -> folder saved from the UI ->
/// the user's Downloads folder -> home directory -> current directory.
pub fn resolve_watch_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("WATCH_DIR") {
        match validate_watch_dir(&override_dir) {
            Ok(path) => return path,
            Err(e) => warn!(path = %override_dir, error = %e, "Ignoring invalid WATCH_DIR"),
        }
    }

    if let Some(saved) = read_settings().watch_dir {
        match validate_watch_dir(&saved) {
            Ok(path) => return path,
            Err(e) => warn!(path = %saved, error = %e, "Ignoring invalid saved watch folder"),
        }
    }

    dirs::download_dir()
        .filter(|d| d.is_dir())
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Validate a user-supplied folder before the organizer is allowed to move files out of it.
pub fn validate_watch_dir(raw: &str) -> Result<PathBuf, String> {
    // Explorer's "Copy as path" wraps the path in quotes.
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err("Please enter a folder path.".into());
    }

    // Drop trailing separators so the same folder always has the same string form,
    // but keep drive/filesystem roots ("C:\\", "/") intact (they are rejected below).
    let without_sep = trimmed.trim_end_matches(['/', '\\']);
    let trimmed = if without_sep.is_empty() || without_sep.ends_with(':') {
        trimmed
    } else {
        without_sep
    };

    let path = if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        let home = dirs::home_dir().ok_or("Could not resolve your home directory.")?;
        home.join(trimmed[1..].trim_start_matches(['/', '\\']))
    } else {
        PathBuf::from(trimmed)
    };

    if !path.is_absolute() {
        return Err(format!("Please enter a full (absolute) folder path, e.g. {}", example_path()));
    }
    if !path.exists() {
        return Err(format!("Folder does not exist: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("Not a folder: {}", path.display()));
    }
    if path.parent().is_none() {
        return Err("Refusing to organize the root of a drive. Choose a specific folder.".into());
    }
    if is_protected_location(&path) {
        return Err(format!(
            "Refusing to organize a system or application folder: {}",
            path.display()
        ));
    }

    Ok(path)
}

fn example_path() -> String {
    dirs::download_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "C:\\Users\\Name\\Downloads".into())
}

fn is_protected_location(path: &Path) -> bool {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    let mut protected: Vec<PathBuf> = vec![app_data_dir()];
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Ok(v) = std::env::var(var) {
            protected.push(PathBuf::from(v));
        }
    }
    if cfg!(unix) {
        for p in ["/bin", "/sbin", "/usr", "/etc", "/System", "/Library", "/Applications", "/opt"] {
            protected.push(PathBuf::from(p));
        }
    }

    protected.iter().any(|p| {
        let p = p.canonicalize().unwrap_or_else(|_| p.clone());
        canonical.starts_with(&p)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_paths() {
        let dir = tempdir().unwrap();
        let s = dir.path().to_string_lossy().to_string();

        assert_eq!(validate_watch_dir(&s).unwrap(), dir.path());
        assert_eq!(validate_watch_dir(&format!("  \"{s}\"  ")).unwrap(), dir.path());
        assert_eq!(validate_watch_dir(&format!("{s}{}", std::path::MAIN_SEPARATOR)).unwrap(), dir.path());

        assert!(validate_watch_dir("").is_err());
        assert!(validate_watch_dir("relative/path").is_err());
        assert!(validate_watch_dir(&dir.path().join("missing").to_string_lossy()).is_err());

        let file = dir.path().join("f.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(validate_watch_dir(&file.to_string_lossy()).is_err());

        #[cfg(windows)]
        assert!(validate_watch_dir("C:\\").is_err());
        #[cfg(unix)]
        assert!(validate_watch_dir("/").is_err());
    }
}

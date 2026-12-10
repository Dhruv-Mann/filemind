pub mod classifier;
pub mod db;
pub mod error;
pub mod extractor;
pub mod fsops;
pub mod mcp;
pub mod settings;
pub mod watcher;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::SystemTime;
use serde::Serialize;
use tauri::Emitter;
use tokio::sync::{Mutex, Semaphore};
use tracing::{error, info, warn};

use classifier::OllamaClassifier;
use db::{Database, FileTransaction};
use mcp::{ClassificationPayload, MoveAndIndexParams};

pub struct AppState {
    pub db: Mutex<Option<Database>>,
    pub db_error: Option<String>,
    pub classifier: OllamaClassifier,
    watch_dir: StdMutex<PathBuf>,
    watcher: StdMutex<Option<watcher::WatcherHandle>>,
    watcher_error: StdMutex<Option<String>>,
    /// One classification at a time: Ollama serves requests sequentially, so firing many in
    /// parallel only makes them time out.
    pipeline: Semaphore,
    /// Serializes file moves and undos (collision checks + rename must be atomic in-process).
    fs_lock: Mutex<()>,
    /// Files currently being processed (dedupes watcher vs. batch runs).
    in_flight: StdMutex<HashSet<PathBuf>>,
    /// Files restored by "Undo" -> their mtime at restore time. They are not re-organized
    /// while unchanged, otherwise the watcher would immediately move them back.
    suppressed: StdMutex<HashMap<PathBuf, Option<SystemTime>>>,
    batch_running: AtomicBool,
}

impl AppState {
    fn new(db: Option<Database>, db_error: Option<String>, watch_dir: PathBuf) -> Self {
        Self {
            db: Mutex::new(db),
            db_error,
            classifier: OllamaClassifier::new(),
            watch_dir: StdMutex::new(watch_dir),
            watcher: StdMutex::new(None),
            watcher_error: StdMutex::new(None),
            pipeline: Semaphore::new(1),
            fs_lock: Mutex::new(()),
            in_flight: StdMutex::new(HashSet::new()),
            suppressed: StdMutex::new(HashMap::new()),
            batch_running: AtomicBool::new(false),
        }
    }

    pub fn current_watch_dir(&self) -> PathBuf {
        lock(&self.watch_dir).clone()
    }

    fn suppress(&self, path: &Path) {
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        lock(&self.suppressed).insert(path_key(path), mtime);
    }

    fn is_suppressed(&self, path: &Path) -> bool {
        let key = path_key(path);
        let mut map = lock(&self.suppressed);
        match map.get(&key) {
            None => false,
            Some(recorded) => {
                let current = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                if current == *recorded {
                    true
                } else {
                    // The file changed since it was restored: treat it as new again.
                    map.remove(&key);
                    false
                }
            }
        }
    }
}

/// Lock a std mutex, recovering from poisoning (a panicked task must not brick the app).
fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn path_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Removes a path from the in-flight set when processing ends (including on panic).
struct InFlightGuard {
    state: Arc<AppState>,
    key: PathBuf,
}

impl InFlightGuard {
    fn acquire(state: &Arc<AppState>, path: &Path) -> Option<Self> {
        let key = path_key(path);
        if lock(&state.in_flight).insert(key.clone()) {
            Some(Self {
                state: state.clone(),
                key,
            })
        } else {
            None
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        lock(&self.state.in_flight).remove(&self.key);
    }
}

#[derive(Debug, Clone, Serialize)]
struct FileErrorEvent {
    path: String,
    error: String,
}

/// Core pipeline: Extract content -> Classify via local LLM -> Move file -> Write SQLite
/// ledger -> Emit event. Returns `Ok(None)` when the file was skipped.
pub async fn process_detected_file(
    file_path: PathBuf,
    base_dir: PathBuf,
    app_state: Arc<AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Option<FileTransaction>, String> {
    if watcher::should_ignore(&file_path)
        || !file_path.is_file()
        || watcher::is_download_in_progress(&file_path)
        || app_state.is_suppressed(&file_path)
    {
        return Ok(None);
    }

    let Some(_in_flight) = InFlightGuard::acquire(&app_state, &file_path) else {
        return Ok(None);
    };

    let _permit = app_state
        .pipeline
        .acquire()
        .await
        .map_err(|_| "Processing pipeline closed".to_string())?;

    // Things may have changed while we waited for our turn.
    if !file_path.is_file() || app_state.is_suppressed(&file_path) {
        return Ok(None);
    }

    if app_state.db.lock().await.is_none() {
        return Err(format!(
            "Undo ledger is unavailable ({}); not moving files without a record.",
            app_state.db_error.as_deref().unwrap_or("unknown error")
        ));
    }

    info!(path = %file_path.display(), "Processing file through semantic AI classification pipeline");

    // 1. Extract text (blocking + possibly panicking parsers run off the async runtime).
    let extract_path = file_path.clone();
    let content_snippet = tokio::task::spawn_blocking(move || extractor::extract_content(&extract_path))
        .await
        .map_err(|_| format!("Content extraction crashed for {}", file_path.display()))?
        .map_err(|e| e.to_string())?;

    // 2. Classify with the local LLM. Errors (Ollama down, model missing) leave the file alone.
    let classification: ClassificationPayload = app_state
        .classifier
        .classify_document(&file_path, &content_snippet)
        .await
        .map_err(|e| e.to_string())?;

    // 3. Move + 4. record, as one critical section.
    let _fs = app_state.fs_lock.lock().await;
    if !file_path.is_file() || app_state.is_suppressed(&file_path) {
        return Ok(None);
    }

    let params = MoveAndIndexParams {
        source_path: file_path.to_string_lossy().into_owned(),
        category_path: classification.category_path,
        summary: classification.summary,
        suggested_filename: classification.suggested_filename,
        confidence: classification.confidence_score,
    };
    let move_base = base_dir.clone();
    let outcome = tokio::task::spawn_blocking(move || mcp::move_and_index(&params, &move_base))
        .await
        .map_err(|_| "File move crashed".to_string())?
        .map_err(|e| e.to_string())?;

    if outcome.original_path == outcome.new_path {
        return Ok(None);
    }

    let guard = app_state.db.lock().await;
    let Some(db) = guard.as_ref() else {
        let _ = fsops::move_file(Path::new(&outcome.new_path), Path::new(&outcome.original_path));
        return Err("Undo ledger became unavailable; the move was reverted.".into());
    };

    match db.record_transaction(
        &outcome.original_path,
        &outcome.new_path,
        &outcome.summary,
        &outcome.category_path,
        outcome.confidence,
    ) {
        Ok(tx) => {
            info!(id = %tx.id, category = %tx.category_path, "Emitting file-processed event to frontend");
            let _ = app_handle.emit("file-processed", &tx);
            Ok(Some(tx))
        }
        Err(e) => {
            // Never leave a move behind that cannot be undone.
            if let Err(rb) = fsops::move_file(Path::new(&outcome.new_path), Path::new(&outcome.original_path)) {
                error!(error = %rb, "Failed to revert move after ledger write failure");
            }
            Err(format!("Failed to record move in ledger (move reverted): {}", e))
        }
    }
}

/// (Re)start the folder watcher. Dropping the previous handle stops the old watcher and
/// ends its consumer loop.
fn start_watcher(state: &Arc<AppState>, app: &tauri::AppHandle, dir: PathBuf) -> Result<(), String> {
    let (handle, mut rx) = watcher::start_debounced_watcher(dir.clone()).map_err(|e| e.to_string())?;
    *lock(&state.watcher) = Some(handle);
    *lock(&state.watcher_error) = None;

    let st = state.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(file_path) = rx.recv().await {
            // Ignore late events from a folder we are no longer watching.
            if file_path.parent() != Some(dir.as_path()) || st.current_watch_dir() != dir {
                continue;
            }
            let st = st.clone();
            let app = app.clone();
            let base = dir.clone();
            // Each file gets its own task so one failure/panic can't stop the watcher loop.
            tauri::async_runtime::spawn(async move {
                if let Err(e) = process_detected_file(file_path.clone(), base, st, app.clone()).await {
                    warn!(path = %file_path.display(), error = %e, "Automatic organization failed");
                    let _ = app.emit(
                        "file-error",
                        FileErrorEvent {
                            path: file_path.to_string_lossy().into_owned(),
                            error: e,
                        },
                    );
                }
            });
        }
    });

    Ok(())
}

#[tauri::command]
fn get_watch_directory(state: tauri::State<'_, Arc<AppState>>) -> String {
    state.current_watch_dir().to_string_lossy().into_owned()
}

#[tauri::command]
fn set_watch_directory(
    path: String,
    state: tauri::State<'_, Arc<AppState>>,
    app_handle: tauri::AppHandle,
) -> Result<String, String> {
    let dir = settings::validate_watch_dir(&path)?;
    let state = state.inner().clone();

    if dir != state.current_watch_dir() || lock(&state.watcher).is_none() {
        *lock(&state.watch_dir) = dir.clone();
        if let Err(e) = start_watcher(&state, &app_handle, dir.clone()) {
            *lock(&state.watcher) = None;
            *lock(&state.watcher_error) = Some(e.clone());
            return Err(e);
        }
        if let Err(e) = settings::save_watch_dir(&dir) {
            warn!(error = %e, "Failed to persist watch folder");
        }
        info!(path = %dir.display(), "Watch folder changed");
    }

    Ok(dir.to_string_lossy().into_owned())
}

#[tauri::command]
async fn get_model_info(state: tauri::State<'_, Arc<AppState>>) -> Result<serde_json::Value, String> {
    let status = state.classifier.status().await;
    Ok(serde_json::json!({
        "model": state.classifier.get_model_name(),
        "base_url": state.classifier.get_base_url(),
        "available": status.reachable,
        "model_installed": status.model_installed,
        "watch_dir": state.current_watch_dir().to_string_lossy(),
        "watcher_active": lock(&state.watcher).is_some(),
        "watcher_error": lock(&state.watcher_error).clone(),
        "db_error": state.db_error,
    }))
}

#[tauri::command]
fn extract_file_content(file_path: String) -> Result<String, String> {
    let path = PathBuf::from(file_path);
    extractor::extract_content(&path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn classify_text(
    file_path: String,
    content: String,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<ClassificationPayload, String> {
    let path = PathBuf::from(file_path);
    state
        .classifier
        .classify_document(&path, &content)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_mcp_tools() -> serde_json::Value {
    mcp::list_mcp_tools()
}

#[tauri::command]
async fn get_transactions(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<FileTransaction>, String> {
    let guard = state.db.lock().await;
    if let Some(ref db) = *guard {
        db.list_transactions().map_err(|e| e.to_string())
    } else {
        Ok(Vec::new())
    }
}

#[tauri::command]
async fn undo_transaction(
    id: String,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<FileTransaction, String> {
    let _fs = state.fs_lock.lock().await;
    let guard = state.db.lock().await;
    let db = guard.as_ref().ok_or("Database is not initialized")?;
    let tx = db.undo_transaction(&id).map_err(|e| e.to_string())?;
    // Keep the watcher from immediately re-organizing the restored file.
    state.suppress(Path::new(&tx.original_path));
    Ok(tx)
}

#[derive(Debug, Serialize)]
struct BatchSummary {
    total: usize,
    moved: usize,
    skipped: usize,
    failed: usize,
    first_error: Option<String>,
}

/// Clears the batch flag even if the command future is dropped or panics.
struct BatchFlag<'a>(&'a AtomicBool);
impl Drop for BatchFlag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
async fn run_batch_processing(
    state: tauri::State<'_, Arc<AppState>>,
    app_handle: tauri::AppHandle,
) -> Result<BatchSummary, String> {
    if state.batch_running.swap(true, Ordering::SeqCst) {
        return Err("Categorization is already running.".into());
    }
    let _flag = BatchFlag(&state.batch_running);

    let status = state.classifier.status().await;
    if !status.reachable {
        return Err(format!(
            "Ollama is not running at {}. Start Ollama and try again — no files were moved.",
            state.classifier.get_base_url()
        ));
    }
    if !status.model_installed {
        return Err(format!(
            "The model '{0}' is not installed in Ollama. Run: ollama pull {0}",
            state.classifier.get_model_name()
        ));
    }

    let watch_dir = state.current_watch_dir();
    let files: Vec<PathBuf> = std::fs::read_dir(&watch_dir)
        .map_err(|e| format!("Cannot read folder {}: {}", watch_dir.display(), e))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && !watcher::should_ignore(path))
        .collect();

    let mut summary = BatchSummary {
        total: files.len(),
        moved: 0,
        skipped: 0,
        failed: 0,
        first_error: None,
    };

    for path in files {
        let task = tauri::async_runtime::spawn(process_detected_file(
            path.clone(),
            watch_dir.clone(),
            state.inner().clone(),
            app_handle.clone(),
        ));
        match task.await {
            Ok(Ok(Some(_))) => summary.moved += 1,
            Ok(Ok(None)) => summary.skipped += 1,
            Ok(Err(e)) => {
                warn!(path = %path.display(), error = %e, "Batch item failed");
                summary.failed += 1;
                summary.first_error.get_or_insert(e);
            }
            Err(e) => {
                error!(path = %path.display(), error = %e, "Batch item crashed");
                summary.failed += 1;
                summary.first_error.get_or_insert_with(|| format!("Processing crashed for {}", path.display()));
            }
        }
    }

    Ok(summary)
}

#[tauri::command]
fn launch_external_url(url: String) -> Result<(), String> {
    let parsed = reqwest::Url::parse(&url).map_err(|e| format!("Invalid URL: {}", e))?;
    if parsed.scheme() != "https" {
        return Err("Only https:// links can be opened.".into());
    }
    let url = parsed.as_str();

    // No shell is involved, so characters like `&` in the URL cannot inject commands.
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();

    result.map(|_| ()).map_err(|e| format!("Failed to open browser: {}", e))
}

/// Log to a size-capped file in the app data folder (the release build has no console).
fn init_file_logging() {
    let dir = settings::app_data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let log_path = dir.join("filemind.log");
    if std::fs::metadata(&log_path).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&log_path, dir.join("filemind.old.log"));
    }
    if let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(StdMutex::new(file))
            .try_init();
    }
}

/// Log to stderr (used by the MCP server; MCP clients capture server stderr).
pub fn init_stderr_logging() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_file_logging();

    let (database, db_error) = match Database::new(&settings::ledger_path()) {
        Ok(db) => (Some(db), None),
        Err(e) => {
            error!(error = %e, "Failed to open the undo ledger; automatic organization is disabled");
            (None, Some(e.to_string()))
        }
    };

    let app_state = Arc::new(AppState::new(database, db_error, settings::resolve_watch_dir()));
    let state_for_setup = app_state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(app_state)
        .setup(move |app| {
            let watch_dir = state_for_setup.current_watch_dir();
            match start_watcher(&state_for_setup, app.handle(), watch_dir.clone()) {
                Ok(()) => info!(watch_dir = %watch_dir.display(), "Debounced watcher background loop initialized"),
                Err(e) => {
                    error!(error = %e, "Failed to start folder watcher");
                    *lock(&state_for_setup.watcher_error) = Some(e);
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_watch_directory,
            set_watch_directory,
            get_model_info,
            extract_file_content,
            classify_text,
            get_mcp_tools,
            get_transactions,
            undo_transaction,
            run_batch_processing,
            launch_external_url
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

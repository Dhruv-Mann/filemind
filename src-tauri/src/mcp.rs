use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::{extractor, fsops, settings, watcher};

/// Files classified below this confidence go to `_Needs_Review/`.
pub const CONFIDENCE_THRESHOLD: f64 = 0.70;
pub const NEEDS_REVIEW_DIR: &str = "_Needs_Review";

const MAX_CATEGORY_DEPTH: usize = 3;
const MAX_SEGMENT_CHARS: usize = 64;
const MAX_FILENAME_CHARS: usize = 150;

/// MCP protocol revisions this server can speak (only the basic tools feature set is used).
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC 2.0 Request Payload
#[derive(Debug, Deserialize, Serialize)]
pub struct JsonRpcRequest {
    #[serde(default)]
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// JSON-RPC 2.0 Response Payload
#[derive(Debug, Deserialize, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Classification LLM Response Contract
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClassificationPayload {
    pub category_path: String,
    pub confidence_score: f64,
    pub summary: String,
    pub suggested_filename: String,
}

/// Parameters for `move_and_index` tool
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MoveAndIndexParams {
    pub source_path: String,
    pub category_path: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub suggested_filename: String,
    pub confidence: f64,
}

/// Outcome of a successful move.
#[derive(Debug, Clone, Serialize)]
pub struct MoveOutcome {
    pub original_path: String,
    pub new_path: String,
    pub category_path: String,
    pub summary: String,
    pub confidence: f64,
}

/// MCP Tool Definitions (JSON Schema discovery)
pub fn list_mcp_tools() -> Value {
    json!({
        "tools": [
            {
                "name": "list_files",
                "description": "List the files waiting to be organized in Filemind's target folder (top level only). Returns the folder path and each file's absolute path, size and modification time.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "extract_content",
                "description": "Extract plain text (first 2000 chars) from a document (PDF, DOCX, TXT, MD) or basic metadata for other files. The file must be inside Filemind's target folder.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": {
                            "type": "string",
                            "description": "Absolute path to the target file."
                        }
                    },
                    "required": ["file_path"]
                }
            },
            {
                "name": "move_and_index",
                "description": "Move a file from Filemind's target folder into a category sub-folder (e.g. Financials/Invoices) and record it in the undo ledger. Existing files are never overwritten; confidence below 0.70 routes the file to _Needs_Review.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "source_path": { "type": "string", "description": "Absolute path of the file to move." },
                        "category_path": { "type": "string", "description": "Relative category folder, e.g. Financials/Invoices" },
                        "summary": { "type": "string", "description": "One-sentence description of the file." },
                        "suggested_filename": { "type": "string", "description": "Optional new file name. The original extension is always kept." },
                        "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                    },
                    "required": ["source_path", "category_path", "confidence"]
                }
            }
        ]
    })
}

/// Sanitize one folder/file name component so it is valid on Windows, macOS and Linux and
/// cannot be used for path traversal.
fn sanitize_component(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect();
    // Leading dots would create hidden entries (and ".." traversal); trailing dots and
    // spaces are invalid on Windows.
    let trimmed = cleaned
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' '])
        .trim();
    let mut result: String = trimmed.chars().take(max_chars).collect();
    result = result.trim_end_matches(['.', ' ']).to_string();

    let stem_upper = result.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem_upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
            && stem_upper.len() == 4
            && stem_upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        result.insert(0, '_');
    }
    result
}

/// Turn an LLM/MCP-supplied category into safe relative folder segments.
pub fn sanitize_category_path(raw: &str) -> Vec<String> {
    let segments: Vec<String> = raw
        .split(['/', '\\'])
        .map(|s| sanitize_component(s, MAX_SEGMENT_CHARS))
        .filter(|s| !s.is_empty())
        .take(MAX_CATEGORY_DEPTH)
        .collect();
    if segments.is_empty() {
        vec![NEEDS_REVIEW_DIR.to_string()]
    } else {
        segments
    }
}

/// Pick a safe destination file name. The original extension is always preserved so a
/// model can never turn `invoice.pdf` into `invoice` or `invoice.exe`.
pub fn sanitize_filename(suggested: &str, original_name: &str) -> String {
    let original = Path::new(original_name);
    let original_ext = original.extension().map(|e| e.to_string_lossy().into_owned());

    // Never rename extension-less files (we couldn't preserve a type we don't know).
    let Some(original_ext) = original_ext else {
        return original_name.to_string();
    };

    let last_component = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let candidate = sanitize_component(last_component, MAX_FILENAME_CHARS);
    if candidate.is_empty() {
        return original_name.to_string();
    }

    let candidate_ext = Path::new(&candidate)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase());
    if candidate_ext.as_deref() == Some(original_ext.to_lowercase().as_str()) {
        candidate
    } else {
        format!("{candidate}.{original_ext}")
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Ensure `path` is inside `base` (after resolving symlinks/junctions).
fn ensure_inside(base: &Path, path: &Path) -> AppResult<()> {
    if canonical(path).starts_with(canonical(base)) {
        Ok(())
    } else {
        Err(AppError::Filesystem(format!(
            "Path is outside the organized folder ({}): {}",
            base.display(),
            path.display()
        )))
    }
}

/// Execute the `extract_content` MCP tool call
pub fn handle_extract_content(params: &Value, base_organize_dir: &Path) -> AppResult<Value> {
    let file_path_str = params
        .get("file_path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::Extraction("Missing required parameter: file_path".into()))?;

    let path = PathBuf::from(file_path_str);
    ensure_inside(base_organize_dir, &path)?;
    let extracted_text = extractor::extract_content(&path)?;

    Ok(json!({ "file_path": file_path_str, "text": extracted_text }))
}

/// Execute the `list_files` MCP tool call
pub fn handle_list_files(base_organize_dir: &Path) -> AppResult<Value> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(base_organize_dir)?.flatten() {
        let path = entry.path();
        if !path.is_file() || watcher::should_ignore(&path) {
            continue;
        }
        let meta = entry.metadata().ok();
        files.push(json!({
            "path": path.to_string_lossy(),
            "size_bytes": meta.as_ref().map(|m| m.len()),
            "modified": meta
                .and_then(|m| m.modified().ok())
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()),
        }));
    }
    Ok(json!({ "folder": base_organize_dir.to_string_lossy(), "files": files }))
}

/// Move a file into its category folder inside `base_organize_dir`.
///
/// Callers that may run concurrently must serialize calls (the GUI uses a mutex), because
/// collision resolution checks for existing files before renaming.
pub fn move_and_index(p: &MoveAndIndexParams, base_organize_dir: &Path) -> AppResult<MoveOutcome> {
    let source = PathBuf::from(&p.source_path);
    if !source.is_file() {
        return Err(AppError::Filesystem(format!(
            "Source file does not exist: {}",
            p.source_path
        )));
    }
    if !base_organize_dir.is_dir() {
        return Err(AppError::Filesystem(format!(
            "Organized folder does not exist: {}",
            base_organize_dir.display()
        )));
    }
    ensure_inside(base_organize_dir, &source)?;

    let confidence = if p.confidence.is_finite() { p.confidence.clamp(0.0, 1.0) } else { 0.0 };

    let segments = if confidence < CONFIDENCE_THRESHOLD {
        warn!(
            confidence,
            source = %source.display(),
            "Low confidence score, routing to _Needs_Review/"
        );
        vec![NEEDS_REVIEW_DIR.to_string()]
    } else {
        sanitize_category_path(&p.category_path)
    };
    let effective_category = segments.join("/");

    let target_dir = segments
        .iter()
        .fold(base_organize_dir.to_path_buf(), |acc, seg| acc.join(seg));

    // Sanitized segments cannot escape lexically; this also catches symlinks/junctions
    // inside the folder that point elsewhere.
    std::fs::create_dir_all(&target_dir)?;
    ensure_inside(base_organize_dir, &target_dir)?;

    let original_name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let file_name = sanitize_filename(&p.suggested_filename, &original_name);

    // Already in place (e.g. an MCP client re-filing an organized file into the same folder).
    if canonical(&target_dir.join(&file_name)) == canonical(&source) {
        return Ok(MoveOutcome {
            original_path: source.to_string_lossy().into_owned(),
            new_path: source.to_string_lossy().into_owned(),
            category_path: effective_category,
            summary: p.summary.clone(),
            confidence,
        });
    }

    let destination = fsops::unique_path(&target_dir, &file_name);
    fsops::move_file(&source, &destination)?;

    info!(
        from = %source.display(),
        to = %destination.display(),
        confidence,
        "File moved successfully"
    );

    Ok(MoveOutcome {
        original_path: source.to_string_lossy().into_owned(),
        new_path: destination.to_string_lossy().into_owned(),
        category_path: effective_category,
        summary: p.summary.clone(),
        confidence,
    })
}

/// Resolve destination for a file name inside a category (kept for API compatibility).
pub fn resolve_target_path(base_dir: &Path, category_path: &str, filename: &str) -> PathBuf {
    let target_dir = sanitize_category_path(category_path)
        .iter()
        .fold(base_dir.to_path_buf(), |acc, seg| acc.join(seg));
    fsops::unique_path(&target_dir, filename)
}

// ---------------------------------------------------------------------------------------
// stdio MCP server
// ---------------------------------------------------------------------------------------

/// Context for serving MCP tool calls.
pub struct McpContext {
    pub base_dir: PathBuf,
    pub db: Option<Database>,
}

fn tool_result(value: Value, is_error: bool) -> Value {
    let text = match &value {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn call_tool(name: &str, arguments: &Value, ctx: &McpContext) -> AppResult<Value> {
    match name {
        "list_files" => handle_list_files(&ctx.base_dir),
        "extract_content" => handle_extract_content(arguments, &ctx.base_dir),
        "move_and_index" => {
            let p: MoveAndIndexParams = serde_json::from_value(arguments.clone())
                .map_err(|e| AppError::Filesystem(format!("Invalid move_and_index parameters: {}", e)))?;
            let db = ctx.db.as_ref().ok_or_else(|| {
                AppError::Database("Undo ledger is unavailable; refusing to move files without a record.".into())
            })?;
            let outcome = move_and_index(&p, &ctx.base_dir)?;
            if outcome.original_path != outcome.new_path {
                if let Err(e) = db.record_transaction(
                    &outcome.original_path,
                    &outcome.new_path,
                    &outcome.summary,
                    &outcome.category_path,
                    outcome.confidence,
                ) {
                    // Never leave an unrecorded (un-undoable) move behind.
                    let _ = fsops::move_file(Path::new(&outcome.new_path), Path::new(&outcome.original_path));
                    return Err(e);
                }
            }
            serde_json::to_value(&outcome).map_err(|e| AppError::Filesystem(e.to_string()))
        }
        _ => Err(AppError::Classification(format!("Unknown tool: {}", name))),
    }
}

fn rpc_error(id: Value, code: i32, message: impl Into<String>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
            data: None,
        }),
    }
}

/// Handle one JSON-RPC 2.0 message. Returns `None` for notifications (no `id`), which must
/// not be answered.
pub fn process_jsonrpc_request(req: JsonRpcRequest, ctx: &McpContext) -> Option<JsonRpcResponse> {
    let id = req.id.clone()?;

    let result = match req.method.as_str() {
        "initialize" => {
            let requested = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                SUPPORTED_PROTOCOL_VERSIONS[0]
            };
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "filemind", "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!(
                    "Filemind organizes files in {}. Use list_files to see pending files, extract_content to read them, and move_and_index to file them into category folders. Every move can be undone from the Filemind app.",
                    ctx.base_dir.display()
                )
            })
        }
        "ping" => json!({}),
        "tools/list" => list_mcp_tools(),
        "tools/call" => {
            let params = req.params.unwrap_or(json!({}));
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            if !matches!(name, "list_files" | "extract_content" | "move_and_index") {
                return Some(rpc_error(id, -32602, format!("Unknown tool: {}", name)));
            }
            // Tool failures are reported inside the result so the model can see them.
            match call_tool(name, &arguments, ctx) {
                Ok(v) => tool_result(v, false),
                Err(e) => tool_result(Value::String(e.to_string()), true),
            }
        }
        other => return Some(rpc_error(id, -32601, format!("Method not found: {}", other))),
    };

    Some(JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: Some(result),
        error: None,
    })
}

/// Handle one raw line from stdin; returns the serialized reply, if any.
pub fn handle_message_line(line: &str, ctx: &McpContext) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }

    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::to_string(&rpc_error(Value::Null, -32700, format!("Parse error: {}", e))).ok()
        }
    };

    let handle_one = |v: Value| -> Option<JsonRpcResponse> {
        // Responses from the client (no "method") need no reply.
        v.get("method")?;
        match serde_json::from_value::<JsonRpcRequest>(v.clone()) {
            Ok(req) => process_jsonrpc_request(req, ctx),
            Err(e) => v
                .get("id")
                .cloned()
                .map(|id| rpc_error(id, -32600, format!("Invalid request: {}", e))),
        }
    };

    match value {
        Value::Array(batch) => {
            let replies: Vec<JsonRpcResponse> = batch.into_iter().filter_map(handle_one).collect();
            if replies.is_empty() {
                None
            } else {
                serde_json::to_string(&replies).ok()
            }
        }
        single => handle_one(single).and_then(|r| serde_json::to_string(&r).ok()),
    }
}

/// Take over the process's stdout for protocol messages and point the OS-level stdout at
/// stderr, so stray `println!`s from dependencies (pdf-extract prints diagnostics) can never
/// corrupt the JSON-RPC stream.
fn take_protocol_stdout() -> Box<dyn Write> {
    #[cfg(windows)]
    {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
        // SAFETY: plain Win32 calls on this process's standard handles. Ownership of the
        // original stdout handle moves to the returned File; std's stdout looks the handle up
        // on every write, so it now goes to stderr.
        unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            if !out.is_null() && out != INVALID_HANDLE_VALUE {
                let err = GetStdHandle(STD_ERROR_HANDLE);
                if SetStdHandle(STD_OUTPUT_HANDLE, err) != 0 {
                    return Box::new(std::fs::File::from_raw_handle(out as _));
                }
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        // SAFETY: dup/dup2 on the standard descriptors of this process.
        unsafe {
            let fd = libc::dup(1);
            if fd >= 0 && libc::dup2(2, 1) >= 0 {
                return Box::new(std::fs::File::from_raw_fd(fd));
            }
        }
    }
    Box::new(std::io::stdout())
}

/// Run Filemind as a stdio MCP server (`filemind --mcp`). Returns the process exit code.
pub fn run_stdio_server() -> i32 {
    let mut out = take_protocol_stdout();

    let base_dir = settings::resolve_watch_dir();
    let db = match Database::new(&settings::ledger_path()) {
        Ok(db) => Some(db),
        Err(e) => {
            warn!(error = %e, "Failed to open undo ledger; move_and_index will be disabled");
            None
        }
    };
    let ctx = McpContext { base_dir, db };
    info!(folder = %ctx.base_dir.display(), "Filemind MCP server listening on stdio");

    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => return 0, // client closed stdin
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                if let Some(reply) = handle_message_line(&line, &ctx) {
                    if writeln!(out, "{}", reply).and_then(|_| out.flush()).is_err() {
                        return 1;
                    }
                }
            }
            Err(e) => {
                warn!(error = %e, "Failed to read from stdin");
                return 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn ctx_for(dir: &Path) -> McpContext {
        McpContext {
            base_dir: dir.to_path_buf(),
            db: Some(Database::new(&dir.join(".ledger-test.db")).unwrap()),
        }
    }

    #[test]
    fn test_list_tools() {
        let tools = list_mcp_tools();
        assert_eq!(tools["tools"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn test_collision_resolution() {
        let dir = tempdir().expect("Create tempdir");
        let base = dir.path();

        let path1 = resolve_target_path(base, "Documents", "test.txt");
        assert_eq!(path1, base.join("Documents").join("test.txt"));

        std::fs::create_dir_all(base.join("Documents")).unwrap();
        std::fs::write(base.join("Documents").join("test.txt"), "existing").unwrap();

        let path2 = resolve_target_path(base, "Documents", "test.txt");
        assert_eq!(path2, base.join("Documents").join("test (1).txt"));
    }

    #[test]
    fn test_sanitize_category_path() {
        assert_eq!(sanitize_category_path("Financials/Invoices"), vec!["Financials", "Invoices"]);
        assert_eq!(sanitize_category_path("..\\..\\Windows\\System32"), vec!["Windows", "System32"]);
        assert_eq!(sanitize_category_path("C:/Users/x"), vec!["C", "Users", "x"]);
        assert_eq!(sanitize_category_path("/etc/passwd"), vec!["etc", "passwd"]);
        assert_eq!(sanitize_category_path("a/b/c/d/e"), vec!["a", "b", "c"]);
        assert_eq!(sanitize_category_path(" ../ . /"), vec![NEEDS_REVIEW_DIR]);
        assert_eq!(sanitize_category_path("Work: Q1?/Reports."), vec!["Work Q1", "Reports"]);
        assert_eq!(sanitize_category_path("CON/aux"), vec!["_CON", "_aux"]);
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("report.pdf", "a.pdf"), "report.pdf");
        assert_eq!(sanitize_filename("report", "a.pdf"), "report.pdf");
        assert_eq!(sanitize_filename("evil.exe", "a.pdf"), "evil.exe.pdf");
        assert_eq!(sanitize_filename("../../x/report.PDF", "a.pdf"), "report.PDF");
        assert_eq!(sanitize_filename("", "a.pdf"), "a.pdf");
        assert_eq!(sanitize_filename("..", "a.pdf"), "a.pdf");
        assert_eq!(sanitize_filename("new.txt", "Makefile"), "Makefile");
    }

    #[test]
    fn test_move_and_index_stays_inside_base() {
        let dir = tempdir().unwrap();
        let base = dir.path().join("downloads");
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("invoice.pdf");
        std::fs::write(&src, "pdf").unwrap();

        let outcome = move_and_index(
            &MoveAndIndexParams {
                source_path: src.to_string_lossy().into(),
                category_path: "../../outside".into(),
                summary: "s".into(),
                suggested_filename: "C:\\Windows\\invoice.pdf".into(),
                confidence: 0.9,
            },
            &base,
        )
        .unwrap();

        assert_eq!(PathBuf::from(&outcome.new_path), base.join("outside").join("invoice.pdf"));
        assert!(!dir.path().join("outside").exists(), "nothing may be created outside base");
    }

    #[test]
    fn test_move_never_overwrites_and_low_confidence_goes_to_review() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join(NEEDS_REVIEW_DIR)).unwrap();
        std::fs::write(base.join(NEEDS_REVIEW_DIR).join("a.txt"), "existing").unwrap();
        std::fs::write(base.join("a.txt"), "incoming").unwrap();

        let outcome = move_and_index(
            &MoveAndIndexParams {
                source_path: base.join("a.txt").to_string_lossy().into(),
                category_path: "Docs/Text".into(),
                summary: String::new(),
                suggested_filename: "a.txt".into(),
                confidence: 0.2,
            },
            base,
        )
        .unwrap();

        assert_eq!(outcome.category_path, NEEDS_REVIEW_DIR);
        assert_eq!(std::fs::read_to_string(base.join(NEEDS_REVIEW_DIR).join("a.txt")).unwrap(), "existing");
        assert_eq!(std::fs::read_to_string(&outcome.new_path).unwrap(), "incoming");
    }

    #[test]
    fn test_move_rejects_source_outside_base() {
        let dir = tempdir().unwrap();
        let base = dir.path().join("base");
        std::fs::create_dir_all(&base).unwrap();
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, "x").unwrap();

        let err = move_and_index(
            &MoveAndIndexParams {
                source_path: outside.to_string_lossy().into(),
                category_path: "Docs".into(),
                summary: String::new(),
                suggested_filename: String::new(),
                confidence: 0.9,
            },
            &base,
        );
        assert!(err.is_err());
        assert!(outside.exists());
    }

    #[test]
    fn test_stdio_protocol_flow() {
        let dir = tempdir().unwrap();
        let ctx = ctx_for(dir.path());
        std::fs::write(dir.path().join("notes.txt"), "Quarterly budget notes").unwrap();

        let init = handle_message_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            &ctx,
        )
        .unwrap();
        let init: Value = serde_json::from_str(&init).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert!(init["result"]["capabilities"]["tools"].is_object());

        // Notifications get no reply.
        assert!(handle_message_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &ctx).is_none());

        let list: Value = serde_json::from_str(
            &handle_message_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_files","arguments":{}}}"#, &ctx).unwrap(),
        )
        .unwrap();
        let text = list["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("notes.txt"));
        assert!(!text.contains(".ledger-test.db"), "dotfiles are hidden");

        let src = dir.path().join("notes.txt").to_string_lossy().replace('\\', "\\\\");
        let mv: Value = serde_json::from_str(&handle_message_line(
            &format!(r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"move_and_index","arguments":{{"source_path":"{src}","category_path":"Work/Budgets","summary":"Budget","confidence":0.9}}}}}}"#),
            &ctx,
        ).unwrap()).unwrap();
        assert_eq!(mv["result"]["isError"], false, "{mv}");
        assert!(dir.path().join("Work").join("Budgets").join("notes.txt").exists());
        assert_eq!(ctx.db.as_ref().unwrap().list_transactions().unwrap().len(), 1);

        let unknown: Value = serde_json::from_str(
            &handle_message_line(r#"{"jsonrpc":"2.0","id":4,"method":"nope"}"#, &ctx).unwrap(),
        )
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);

        let parse_err: Value = serde_json::from_str(&handle_message_line("{not json", &ctx).unwrap()).unwrap();
        assert_eq!(parse_err["error"]["code"], -32700);
    }
}

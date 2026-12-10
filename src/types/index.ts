export interface FileTransaction {
  id: string;
  original_path: string;
  new_path: string;
  timestamp: string;
  summary: string;
  category_path: string;
  confidence: number;
  undo_status: boolean;
}

export interface McpTool {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
}

export interface ModelInfo {
  model: string;
  base_url: string;
  /** Ollama server reachable */
  available: boolean;
  /** Configured model has been pulled into Ollama */
  model_installed: boolean;
  watch_dir: string;
  watcher_active: boolean;
  watcher_error: string | null;
  db_error: string | null;
}

export interface BatchSummary {
  total: number;
  moved: number;
  skipped: number;
  failed: number;
  first_error: string | null;
}

export interface FileErrorEvent {
  path: string;
  error: string;
}

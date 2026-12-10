# Filemind

Privacy-first, local AI file organization powered by Tauri v2, Rust, and Ollama.

Filemind automatically organizes your Downloads directory using local LLMs for semantic classification. It includes an MCP server for integration with Claude Desktop and Cursor IDE.

## Architecture

```mermaid
flowchart TD
    A[New File in Downloads] --> B["Debounced Watcher (4s)"]
    B --> C[Content Extractor]
    C --> D[Local Ollama LLM]
    D --> E{Semantic Category}
    E --> F[MCP Engine]
    F --> G[SQLite Ledger]
    G --> H[React UI]
    H --> I[Undo System]
```

## Features

**Local & Private**  
All processing happens on your machine. No cloud dependencies.

**Semantic Classification**  
Uses Ollama LLM (qwen3.5:4b) to understand document content, not just file extensions.

**Tauri v2 + Rust**  
High-performance backend with minimal memory footprint.

**MCP Integration**  
Exposes `extract_content` and `move_and_index` tools for IDE integration.

**Transaction Ledger**  
SQLite WAL database tracks all file movements for instant undo.

**Modern UI**  
React, TypeScript, and TailwindCSS interface.

## Quick Start

### Download

Get the installer from [filemind.vercel.app](https://filemind.vercel.app) or the [Releases](https://github.com/Dhruv-Mann/filemind/releases) page:
- Windows: the `*-setup.exe` installer
- macOS: the `.dmg` (universal: Apple Silicon and Intel)

### Install Ollama

Filemind requires [Ollama](https://ollama.com/) running locally at `http://localhost:11434`:

```bash
ollama pull qwen3.5:4b
```

If Ollama is not running, Filemind leaves files where they are. Use `OLLAMA_MODEL` / `OLLAMA_BASE_URL` to use a different model or server.

## Development

### Prerequisites

- [Node.js v20+](https://nodejs.org/)
- [Rust Stable](https://www.rust-lang.org/tools/install)
- [Ollama](https://ollama.com/)

### Desktop App

```bash
git clone https://github.com/Dhruv-Mann/filemind.git
cd filemind
npm install
npm run tauri dev
```

### Landing Page

```bash
cd website
npm install
npm run dev
```

## MCP Integration

Running the installed app with `--mcp` starts a stdio MCP server (tools: `list_files`, `extract_content`, `move_and_index`) that works on the same folder and undo ledger as the desktop app. Add it to Claude Desktop or Cursor:

```json
{
  "mcpServers": {
    "filemind": {
      "command": "C:\\Users\\<you>\\AppData\\Local\\Filemind\\local_mcp_file_organizer.exe",
      "args": ["--mcp"]
    }
  }
}
```

On macOS use `/Applications/Filemind.app/Contents/MacOS/local_mcp_file_organizer`. Set `"env": { "WATCH_DIR": "..." }` to override the organized folder.

## License

Built by [Dhruv Mann](https://github.com/Dhruv-Mann).  
Licensed under the [MIT License](LICENSE).

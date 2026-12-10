// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `filemind --mcp` runs the stdio MCP server (for Claude Desktop, Cursor, ...) instead
    // of the desktop UI.
    if std::env::args().skip(1).any(|arg| arg == "--mcp") {
        local_mcp_file_organizer::init_stderr_logging();
        std::process::exit(local_mcp_file_organizer::mcp::run_stdio_server());
    }
    local_mcp_file_organizer::run();
}

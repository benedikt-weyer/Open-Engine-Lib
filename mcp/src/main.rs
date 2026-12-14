//! Open Engine Lib's MCP server (Model Context Protocol): lets an AI assistant such as Claude
//! search an Engine DJ library and edit its playlists, smart playlists, ratings, cues and
//! loops, analyse tracks, play them, and write the changes to the library when asked.
//!
//! The MCP client starts this program and talks JSON-RPC to it, one message per line on
//! stdin and stdout (the stdio transport). It starts its own library process
//! (`open-engine-backend`, found next to it) with a cache of its own, so it works on working
//! copies of its own, never the UI's; see `docs/mcp.md`. Logs go to stderr.

mod backend;
mod protocol;
mod tools;

use std::process::ExitCode;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main]
async fn main() -> ExitCode {
    let mut server = protocol::Server::new(tools::Session::default());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            // The client closed our stdin: it is done with us.
            Ok(None) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("open-engine-mcp: {error}");
                return ExitCode::FAILURE;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(&line).await {
            let mut text = reply.to_string();
            text.push('\n');
            if stdout.write_all(text.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                return ExitCode::SUCCESS;
            }
        }
    }
}

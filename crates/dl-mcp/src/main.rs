//! MCP server for a Yokogawa DL-series scope, over stdio.
//!
//! Read-only by default: identify, show, measure, capture, screenshot,
//! errors, save_setup, read-only queries. `--allow-write` adds the tools that
//! change the scope (configure, start/stop, single, restore_setup, write).
//! The port is opened on first use and kept; `disconnect` frees it for the
//! `dl` CLI.

use clap::Parser;
use dl_mcp::{DlServer, ScopeArgs};
use rmcp::{ServiceExt, transport::stdio};

/// MCP server exposing a Yokogawa DL-series oscilloscope over RS-232.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    scope: ScopeArgs,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = DlServer::new(Cli::parse().scope)?;
    // stdout carries the protocol; diagnostics go to stderr.
    eprintln!("dl-mcp: {}", server.describe());
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}

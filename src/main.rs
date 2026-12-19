//! `learning-rust`: MCP server and helper commands.

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use learning_rust::{config::Config, migrate, server::LearningRustServer};
use rmcp::{ServiceExt, service::ServerInitializeError, transport::stdio};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "learning-rust",
    version,
    about = "Rust learning system: MCP server, reference sync and state migration"
)]
struct Cli {
    /// Base directory (default: $LEARNING_RUST_DIR, else ~/learning-rust)
    #[arg(long, global = true)]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the MCP server on stdio (the default)
    Serve,
    /// Download the reference books and convert them to markdown
    #[cfg(feature = "sync")]
    Sync {
        /// Sync only these sources (by name). Default: all.
        sources: Vec<String>,
        /// List the sources and exit
        #[arg(long)]
        list: bool,
    },
    /// Convert the old state.md to state.json
    Migrate,
}

fn main() -> anyhow::Result<()> {
    // Logs go to stderr: stdout carries the MCP protocol.
    // html5ever (the HTML parser used by `sync`) warns about markup it does
    // not fully support, such as "foster parenting not implemented". The
    // pages still convert fine, so keep it quiet unless asked for.
    let directives = std::env::var("LOG_LEVEL")
        .or_else(|_| std::env::var("RUST_LOG"))
        .unwrap_or_else(|_| "info".to_string());
    let directives = if directives.contains("html5ever") {
        directives
    } else {
        format!("{directives},html5ever=error")
    };
    let filter =
        EnvFilter::try_new(&directives).unwrap_or_else(|_| EnvFilter::new("info,html5ever=error"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let cli = Cli::parse();
    let config = Config::from_env(cli.dir);

    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(config),
        #[cfg(feature = "sync")]
        Command::Sync { sources, list } => {
            if list {
                for s in learning_rust::sync::SOURCES {
                    println!("{:<28} {:<7} {}", s.name, s.kind.label(), s.description);
                }
                return Ok(());
            }
            learning_rust::sync::run(&config.references_dir, &sources)
        }
        Command::Migrate => {
            println!("Rust Learning State Migration\n");
            match migrate::run(&config.learning_rust_dir)? {
                migrate::Outcome::NothingToMigrate => {
                    println!(
                        "No state.md found in {}. Nothing to migrate.",
                        config.learning_rust_dir.display()
                    );
                }
                migrate::Outcome::Migrated {
                    concepts,
                    flashcards,
                    sessions,
                } => {
                    println!("\nMigration complete!");
                    println!(
                        "  - Concepts: {concepts}\n  - Flashcards: {flashcards}\n  - Session logs: {sessions}"
                    );
                    println!("\nNew state file: {}", config.state_file.display());
                }
            }
            Ok(())
        }
    }
}

fn serve(config: Config) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        tracing::info!(
            name = learning_rust::server::SERVER_NAME,
            version = learning_rust::server::SERVER_VERSION,
            dir = %config.learning_rust_dir.display(),
            "starting MCP server on stdio"
        );
        let service = match LearningRustServer::new(config).serve(stdio()).await {
            Ok(service) => service,
            // The client went away before its first real request, for example
            // after only a `server/discover` probe. That is not an error.
            Err(ServerInitializeError::ConnectionClosed(_)) => {
                tracing::info!("client closed the connection before starting a session");
                return Ok(());
            }
            Err(e) => return Err(e).context("failed to start the MCP server"),
        };
        tokio::select! {
            quit = service.waiting() => { quit.context("server task failed")?; }
            _ = tokio::signal::ctrl_c() => { tracing::info!("received Ctrl-C, shutting down"); }
        }
        tracing::info!("server stopped");
        Ok(())
    })
}

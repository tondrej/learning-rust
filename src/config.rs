//! Configuration from environment variables.

use std::path::{Path, PathBuf};

/// Paths and limits that the server and the commands use.
#[derive(Debug, Clone)]
pub struct Config {
    pub learning_rust_dir: PathBuf,
    pub state_file: PathBuf,
    pub mentor_file: PathBuf,
    pub references_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub max_interval_days: u32,
    pub max_output_tokens: usize,
}

impl Config {
    pub const DEFAULT_MAX_INTERVAL_DAYS: u32 = 30;
    pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = 8000;

    /// A configuration rooted at `dir` with the default limits.
    pub fn for_dir(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref().to_path_buf();
        Self {
            state_file: dir.join("state.json"),
            mentor_file: dir.join("MENTOR.md"),
            references_dir: dir.join("references"),
            sessions_dir: dir.join("sessions"),
            learning_rust_dir: dir,
            max_interval_days: Self::DEFAULT_MAX_INTERVAL_DAYS,
            max_output_tokens: Self::DEFAULT_MAX_OUTPUT_TOKENS,
        }
    }

    /// Read `LEARNING_RUST_DIR` (or the old `RUST_LEARNING_DIR`), `MAX_INTERVAL_DAYS` and
    /// `MAX_OUTPUT_TOKENS`.
    /// `dir_override` (from the command line) wins over `LEARNING_RUST_DIR`.
    pub fn from_env(dir_override: Option<PathBuf>) -> Self {
        let dir = dir_override
            .or_else(|| std::env::var_os("LEARNING_RUST_DIR").map(PathBuf::from))
            // The old name, from the TypeScript version, still works.
            .or_else(|| std::env::var_os("RUST_LEARNING_DIR").map(PathBuf::from))
            .unwrap_or_else(|| home_dir().join("learning-rust"));
        let mut config = Self::for_dir(dir);
        config.max_interval_days =
            env_number("MAX_INTERVAL_DAYS").unwrap_or(Self::DEFAULT_MAX_INTERVAL_DAYS);
        config.max_output_tokens =
            env_number("MAX_OUTPUT_TOKENS").unwrap_or(Self::DEFAULT_MAX_OUTPUT_TOKENS);
        config
    }
}

fn env_number<T: std::str::FromStr>(name: &str) -> Option<T> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().parse() {
        Ok(v) => Some(v),
        Err(_) => {
            tracing::warn!(%name, value = %raw, "ignoring invalid number, using the default");
            None
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

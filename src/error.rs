//! Structured errors.
//!
//! Every error has a stable machine-readable [`ErrorCode`], a message for
//! people, and optional JSON details. Tool handlers send them to the client as
//! `{ "code", "message", "details" }` inside a tool error result.

use serde::Serialize;
use serde_json::{Value, json};

/// Stable error codes. They serialize as `SCREAMING_SNAKE_CASE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    ValidationError,
    ConceptNotFound,
    FlashcardNotFound,
    ReferenceNotFound,
    FileNotFound,
    FileTooLarge,
    StateParseError,
    StateWriteError,
    StateLocked,
    IoError,
    InternalError,
    UnknownTool,
}

/// The error type of this crate.
#[derive(Debug, thiserror::Error, Serialize)]
#[error("{message}")]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

pub type Result<T, E = AppError> = std::result::Result<T, E>;

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationError, message)
    }

    pub fn concept_not_found(id: &str) -> Self {
        Self::new(
            ErrorCode::ConceptNotFound,
            format!("Concept not found: {id}"),
        )
        .with_details(json!({ "id": id }))
    }

    pub fn flashcard_not_found(id: &str) -> Self {
        Self::new(
            ErrorCode::FlashcardNotFound,
            format!("Flashcard not found: {id}"),
        )
        .with_details(json!({ "id": id }))
    }

    pub fn reference_not_found(source: &str, chapter: &str) -> Self {
        Self::new(
            ErrorCode::ReferenceNotFound,
            format!("Reference not found: {source}/{chapter}"),
        )
        .with_details(json!({ "source": source, "chapter": chapter }))
    }

    pub fn file_too_large(path: &str, size: u64, max_size: u64) -> Self {
        Self::new(
            ErrorCode::FileTooLarge,
            format!(
                "File exceeds size limit: {path} ({size} bytes > {max_size} bytes). \
                 Use pagination or request a specific section."
            ),
        )
        .with_details(json!({ "path": path, "size": size, "maxSize": max_size }))
    }

    pub fn state_parse(message: impl std::fmt::Display) -> Self {
        Self::new(
            ErrorCode::StateParseError,
            format!("Failed to parse state: {message}"),
        )
    }

    pub fn state_write(message: impl std::fmt::Display) -> Self {
        Self::new(
            ErrorCode::StateWriteError,
            format!("Failed to write state: {message}"),
        )
    }

    pub fn state_locked() -> Self {
        Self::new(
            ErrorCode::StateLocked,
            "State file is locked. Try again later.",
        )
    }

    pub fn io(context: impl std::fmt::Display, err: std::io::Error) -> Self {
        Self::new(ErrorCode::IoError, format!("{context}: {err}"))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, message)
    }

    /// The JSON body that a tool error result carries.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({ "message": self.message }))
    }
}

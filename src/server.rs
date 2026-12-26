//! The MCP server, built on the official Rust SDK ([`rmcp`]).
//!
//! It speaks MCP `2026-07-28` (stateless requests, `server/discover`,
//! `resultType`, cache hints) and still answers clients that use the older
//! `initialize` handshake; the SDK handles that negotiation.
//!
//! - **Tools**: the workflow tools from [`crate::tools`].
//! - **Resources**: `learning-rust://references/{source}/{chapter}`.
//! - **Prompts**: `mentor`, from `MENTOR.md`.

use std::path::{Component, Path};

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{common::schema_for_type, router::tool::ToolRouter},
    model::{
        CacheScope, CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse,
        GetPromptResult, Implementation, JsonObject, ListPromptsResult, ListResourcesResult,
        PaginatedRequestParams, Prompt, PromptMessage, ReadResourceRequestParams,
        ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, Role,
        ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde_json::Value;

use crate::config::Config;
use crate::error::{AppError, ErrorCode};
use crate::model::Date;
use crate::state::StateStore;
use crate::text::truncate_to_token_budget;
use crate::tools::{
    DeleteFlashcardInput, EditFlashcardInput, LogLearningInput, QueryInput, RecordReviewInput,
    Tools, parse_input,
};

pub const SERVER_NAME: &str = "learning-rust";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RESOURCE_SCHEME: &str = "learning-rust://references/";
/// Reference files above this size are refused (Block's playbook: 400 KB).
pub const MAX_RESOURCE_SIZE: u64 = 400 * 1024;
/// How long clients may cache list results, in milliseconds.
const LIST_TTL_MS: u64 = 60_000;

const FALLBACK_MENTOR_PROMPT: &str = "You are a Rust learning mentor. Help the user learn Rust \
concepts through real codebase analysis. Focus on ownership, borrowing, lifetimes, and idiomatic patterns.";

#[derive(Debug, Clone)]
pub struct LearningRustServer {
    tools: Tools,
    tool_router: ToolRouter<Self>,
}

impl LearningRustServer {
    pub fn new(config: Config) -> Self {
        Self {
            tools: Tools::new(StateStore::new(config)),
            tool_router: Self::tool_router(),
        }
    }

    fn config(&self) -> &Config {
        self.tools.store().config()
    }

    /// Run a blocking tool handler off the async runtime and turn the result
    /// into a tool result. Domain errors become tool errors (`isError: true`)
    /// so the model can read them and correct itself.
    async fn run<I, F>(
        &self,
        name: &'static str,
        args: JsonObject,
        f: F,
    ) -> Result<CallToolResult, ErrorData>
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        F: FnOnce(&Tools, I, Date) -> crate::error::Result<Value> + Send + 'static,
    {
        tracing::info!(tool = name, "tool called");
        let tools = self.tools.clone();
        let max_tokens = self.config().max_output_tokens;
        let outcome = tokio::task::spawn_blocking(move || {
            let input = parse_input::<I>(Value::Object(args))?;
            f(&tools, input, Date::today())
        })
        .await
        .unwrap_or_else(|e| Err(AppError::internal(format!("Internal error: {e}"))));

        Ok(match outcome {
            Ok(value) => success(value, max_tokens),
            Err(err) => {
                tracing::warn!(tool = name, code = ?err.code, message = %err.message, "tool error");
                failure(&err)
            }
        })
    }
}

fn success(value: Value, max_tokens: usize) -> CallToolResult {
    let pretty = serde_json::to_string_pretty(&value).unwrap_or_default();
    let text = truncate_to_token_budget(&pretty, max_tokens);
    let truncated = text.len() != pretty.len();
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    // Structured content only when the full value fits in the budget.
    if !truncated {
        result.structured_content = Some(value);
    }
    result
}

fn failure(err: &AppError) -> CallToolResult {
    let body = serde_json::to_string_pretty(&err.to_json()).unwrap_or_else(|_| err.message.clone());
    CallToolResult::error(vec![ContentBlock::text(body)])
}

#[tool_router]
impl LearningRustServer {
    /// Initialize a Rust learning session. Returns:
    /// - Summary of progress (concepts by mastery level, total flashcards)
    /// - Due reviews (concepts and flashcards needing review today)
    /// - Recent session log (last 5 entries)
    ///
    /// Use this at the start of any learning conversation to understand current state.
    /// For detailed data, use the 'query' tool with pagination.
    #[tool(annotations(
        title = "Start Learning Session",
        read_only_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn start_session(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run::<serde::de::IgnoredAny, _>("start_session", args, |t, _, today| {
            t.start_session(today)
        })
        .await
    }

    /// Record a review result for a concept or flashcard.
    ///
    /// For concepts, provide:
    /// - type: "concept"
    /// - id: concept ID (e.g., "ownership-borrowing")
    /// - result: "pass" | "partial" | "fail"
    ///
    /// For flashcards, provide:
    /// - type: "flashcard"
    /// - id: flashcard ID
    /// - ease: "easy" | "normal" | "hard"
    ///
    /// Returns the next review date and updated mastery/interval.
    #[tool(
        input_schema = schema_for_type::<RecordReviewInput>(),
        annotations(
            title = "Record Review",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn record_review(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run(
            "record_review",
            args,
            |t, input: RecordReviewInput, today| t.record_review(input, today),
        )
        .await
    }

    /// Log a completed learning session. Call this at the end of a session.
    ///
    /// Required:
    /// - codebase: Name of codebase studied (e.g., "tokio", "axum")
    /// - topic: Main topic covered
    /// - summary: Brief summary of what was learned
    ///
    /// Optional:
    /// - conceptsCovered: Array of concept IDs to mark as "exposed"
    /// - newFlashcards: Array of {question, answer} to create. Each question must make
    ///   sense alone, months later: include the definitions or types it uses, and no
    ///   references to "your code" or "the exercise" (see the newFlashcards field).
    ///
    /// This will:
    /// 1. Update the codebase study history
    /// 2. Add session to the log
    /// 3. Mark specified concepts as exposed (if not already)
    /// 4. Create any new flashcards
    #[tool(
        input_schema = schema_for_type::<LogLearningInput>(),
        annotations(
            title = "Log Learning Session",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn log_learning(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run("log_learning", args, |t, input: LogLearningInput, today| {
            t.log_learning(input, today)
        })
        .await
    }

    /// Query learning state with pagination and filtering.
    ///
    /// Targets:
    /// - "concepts": List concepts (filterable by mastery)
    /// - "flashcards": List flashcards
    /// - "due": Get items due for review
    /// - "summary": Get progress summary
    ///
    /// Options:
    /// - filter.mastery: "not-started" | "exposed" | "internalized"
    /// - filter.dueOnly: true to show only due items
    /// - pagination.offset: Start index (default 0)
    /// - pagination.limit: Max items (default 20, max 50)
    #[tool(
        input_schema = schema_for_type::<QueryInput>(),
        annotations(
            title = "Query State",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn query(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run("query", args, |t, input: QueryInput, today| {
            t.query(input, today)
        })
        .await
    }

    /// Change the question, the answer, or both, of one flashcard.
    ///
    /// Provide:
    /// - id: flashcard ID
    /// - question: new question (optional)
    /// - answer: new answer (optional)
    ///
    /// Give at least one of question and answer. The review schedule does not change.
    /// Returns the card as it is now.
    #[tool(
        input_schema = schema_for_type::<EditFlashcardInput>(),
        annotations(
            title = "Edit Flashcard",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_flashcard(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run("edit_flashcard", args, |t, input: EditFlashcardInput, _| {
            t.edit_flashcard(input)
        })
        .await
    }

    /// Delete one flashcard for good. It cannot be undone through this server.
    ///
    /// Provide:
    /// - id: flashcard ID
    ///
    /// Returns the deleted card's question, so you can confirm it was the right one.
    #[tool(
        input_schema = schema_for_type::<DeleteFlashcardInput>(),
        annotations(
            title = "Delete Flashcard",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn delete_flashcard(&self, args: JsonObject) -> Result<CallToolResult, ErrorData> {
        self.run(
            "delete_flashcard",
            args,
            |t, input: DeleteFlashcardInput, _| t.delete_flashcard(input),
        )
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for LearningRustServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(
            Implementation::new(SERVER_NAME, SERVER_VERSION)
                .with_title("Rust Learning")
                .with_description(
                    "Spaced repetition, session logs and reference books for learning Rust",
                ),
        )
        .with_instructions(concat!(
            "Call start_session at the start of a Rust learning conversation, use query and \
                 record_review to quiz due items, and call log_learning at the end. Use \
                 edit_flashcard to fix or improve a card, and delete_flashcard only when the user \
                 agrees that a card should go. Reference books are resources under \
                 learning-rust://references/. Get the 'mentor' prompt for teaching style.\n\n\
                 Flashcards: ",
            crate::flashcard_rules!(),
            "\n\nExercises: compile every exercise (the starter code and the solution) \
                 before you present it. If an exercise is meant not to compile, say so."
        ))
    }

    // === Resources (references) ===

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let dir = self.config().references_dir.clone();
        let resources = tokio::task::spawn_blocking(move || list_references(&dir))
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        tracing::debug!(count = resources.len(), "listed resources");
        Ok(ListResourcesResult::with_all_items(resources)
            .with_ttl_ms(LIST_TTL_MS)
            .with_cache_scope(CacheScope::Private))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri;
        tracing::info!(%uri, "reading resource");
        let dir = self.config().references_dir.clone();
        let max_tokens = self.config().max_output_tokens;
        let uri_for_read = uri.clone();
        let text =
            tokio::task::spawn_blocking(move || read_reference(&dir, &uri_for_read, max_tokens))
                .await
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
                .map_err(to_protocol_error)?;
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(text, uri).with_mime_type("text/markdown"),
        ])
        .into())
    }

    // === Prompts (mentor) ===

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let mentor = Prompt::new(
            "mentor",
            Some(
                "Rust learning mentor prompt. Defines how the AI should guide Rust learning sessions, \
                 including pedagogy, commands, and interaction patterns.",
            ),
            None,
        )
        .with_title("Rust Mentor");
        Ok(ListPromptsResult::with_all_items(vec![mentor])
            .with_ttl_ms(LIST_TTL_MS)
            .with_cache_scope(CacheScope::Private))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        if request.name != "mentor" {
            return Err(ErrorData::invalid_params(
                format!("Unknown prompt: {}", request.name),
                None,
            ));
        }
        let path = self.config().mentor_file.clone();
        let (text, description) = match tokio::fs::read_to_string(&path).await {
            Ok(content) => (
                truncate_to_token_budget(&content, self.config().max_output_tokens),
                "Rust learning mentor prompt - defines session behavior",
            ),
            Err(_) => (
                FALLBACK_MENTOR_PROMPT.to_string(),
                "Rust learning mentor prompt",
            ),
        };
        let mut result = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]);
        result.description = Some(description.to_string());
        Ok(result.into())
    }
}

fn to_protocol_error(err: AppError) -> ErrorData {
    let data = Some(err.to_json());
    match err.code {
        ErrorCode::ReferenceNotFound | ErrorCode::FileNotFound => {
            ErrorData::resource_not_found(err.message, data)
        }
        ErrorCode::ValidationError | ErrorCode::FileTooLarge => {
            ErrorData::invalid_params(err.message, data)
        }
        _ => ErrorData::internal_error(err.message, data),
    }
}

/// Every `references/{source}/{chapter}.md`, sorted.
pub fn list_references(references_dir: &Path) -> Vec<Resource> {
    let mut out = Vec::new();
    let Ok(sources) = std::fs::read_dir(references_dir) else {
        return out;
    };
    let mut sources: Vec<_> = sources.flatten().filter(|e| e.path().is_dir()).collect();
    sources.sort_by_key(|e| e.file_name());
    for source in sources {
        let source_name = source.file_name().to_string_lossy().into_owned();
        let Ok(chapters) = std::fs::read_dir(source.path()) else {
            continue;
        };
        let mut chapters: Vec<_> = chapters
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
            .collect();
        chapters.sort_by_key(|e| e.file_name());
        for chapter in chapters {
            let chapter_name = chapter.file_name().to_string_lossy().into_owned();
            let mut resource = Resource::new(
                format!("{RESOURCE_SCHEME}{source_name}/{chapter_name}"),
                format!("{source_name}/{chapter_name}"),
            )
            .with_description(format!(
                "Reference: {source_name} - {}",
                chapter_name.trim_end_matches(".md")
            ))
            .with_mime_type("text/markdown");
            if let Ok(meta) = chapter.metadata() {
                resource = resource.with_size(meta.len());
            }
            out.push(resource);
        }
    }
    out
}

/// Read one reference. Refuses paths that leave the references folder and
/// files over [`MAX_RESOURCE_SIZE`].
pub fn read_reference(
    references_dir: &Path,
    uri: &str,
    max_tokens: usize,
) -> crate::error::Result<String> {
    let invalid = || {
        AppError::validation(format!(
            "Invalid resource URI: {uri}. Expected: {RESOURCE_SCHEME}{{source}}/{{chapter}}"
        ))
    };
    let rest = uri.strip_prefix(RESOURCE_SCHEME).ok_or_else(invalid)?;
    let (source, chapter) = rest.split_once('/').ok_or_else(invalid)?;
    if !is_plain_file_name(source) || !is_plain_file_name(chapter) {
        return Err(invalid());
    }

    let path = references_dir.join(source).join(chapter);
    let meta =
        std::fs::metadata(&path).map_err(|_| AppError::reference_not_found(source, chapter))?;
    if !meta.is_file() {
        return Err(AppError::reference_not_found(source, chapter));
    }
    if meta.len() > MAX_RESOURCE_SIZE {
        return Err(AppError::file_too_large(
            &path.display().to_string(),
            meta.len(),
            MAX_RESOURCE_SIZE,
        ));
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|e| AppError::io(format!("Failed to read file: {}", path.display()), e))?;
    Ok(truncate_to_token_budget(&content, max_tokens))
}

/// One normal path component: no separators, no `..`, no hidden files.
fn is_plain_file_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("effective-rust");
        std::fs::create_dir_all(&book).unwrap();
        std::fs::write(book.join("02-types.md"), "# Types").unwrap();
        std::fs::write(book.join("01-preface.md"), "# Preface").unwrap();
        std::fs::write(book.join("_meta.json"), "{}").unwrap();
        std::fs::write(dir.path().join("INDEX.md"), "# Index").unwrap();
        dir
    }

    #[test]
    fn lists_markdown_chapters_sorted() {
        let dir = refs();
        let list = list_references(dir.path());
        let uris: Vec<_> = list.iter().map(|r| r.uri.as_str()).collect();
        assert_eq!(
            uris,
            [
                "learning-rust://references/effective-rust/01-preface.md",
                "learning-rust://references/effective-rust/02-types.md"
            ]
        );
    }

    #[test]
    fn reads_a_chapter() {
        let dir = refs();
        let text = read_reference(
            dir.path(),
            "learning-rust://references/effective-rust/01-preface.md",
            8000,
        )
        .unwrap();
        assert_eq!(text, "# Preface");
    }

    #[test]
    fn refuses_path_traversal() {
        let dir = refs();
        for uri in [
            "learning-rust://references/effective-rust/../INDEX.md",
            "learning-rust://references/../etc/passwd",
            "learning-rust://references/effective-rust/sub/x.md",
            "learning-rust://references/effective-rust/.hidden",
            "file:///etc/passwd",
        ] {
            let err = read_reference(dir.path(), uri, 8000).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationError, "{uri}");
        }
    }

    #[test]
    fn missing_chapter_is_not_found() {
        let dir = refs();
        let err = read_reference(
            dir.path(),
            "learning-rust://references/effective-rust/99-nope.md",
            8000,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ReferenceNotFound);
    }

    #[test]
    fn refuses_large_files() {
        let dir = refs();
        let big = "x".repeat(MAX_RESOURCE_SIZE as usize + 1);
        std::fs::write(dir.path().join("effective-rust/03-big.md"), big).unwrap();
        let err = read_reference(
            dir.path(),
            "learning-rust://references/effective-rust/03-big.md",
            8000,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::FileTooLarge);
    }
}

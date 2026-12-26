//! The workflow tools, without any MCP plumbing.
//!
//! Following Block's MCP playbook: workflow tools instead of CRUD, one risk
//! level per tool, and compact outputs. [`crate::server`] exposes these
//! through the MCP SDK. Every handler takes "today" as an argument so tests
//! can fix the date.
//!
//! | Tool               | Risk        | Purpose                                   |
//! |--------------------|-------------|-------------------------------------------|
//! | `start_session`    | read-only   | Progress summary and due reviews          |
//! | `record_review`    | write       | Record a concept or flashcard review      |
//! | `log_learning`     | write       | Log a session, expose concepts, add cards |
//! | `query`            | read-only   | Paginated, filtered state queries         |
//! | `edit_flashcard`   | overwrite   | Change a card's question or answer        |
//! | `delete_flashcard` | destructive | Remove a card                             |

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{AppError, Result};
use crate::git::{self, CommitOutcome};
use crate::model::{Date, Flashcard, FlashcardEase, FlashcardId, Mastery, ReviewResult};
use crate::spaced_repetition::SpacedRepetition;
use crate::state::{MAX_SESSION_LOG, StateStore, write_atomic};
use crate::text::{slugify, take_chars};

// === Inputs ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReviewKind {
    Concept,
    Flashcard,
}

/// Arguments for record_review.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RecordReviewInput {
    /// Type of item being reviewed
    #[serde(rename = "type")]
    pub kind: ReviewKind,
    /// ID of the concept or flashcard
    pub id: String,
    /// Review result (for concepts)
    #[serde(default)]
    pub result: Option<ReviewResult>,
    /// Ease rating (for flashcards)
    #[serde(default)]
    pub ease: Option<FlashcardEase>,
}

/// The rule for every flashcard question, as a macro so that `concat!` can
/// join it with other text at compile time. It goes into the tool schemas and
/// the server instructions, so the model sees it in every session.
#[macro_export]
macro_rules! flashcard_rules {
    () => {
        "Each card must make sense alone, months later, without the lesson or the \
         conversation: include the definition or type of every struct, enum, function, or \
         variable that the question uses (for example `c: RefCell<Vec<i32>>`); do not refer to \
         \"your code\", \"the exercise\", or names that only mean something in one session; ask \
         about a general rule, not about one bug from one exercise; compile code facts (error \
         codes, output, panic messages) before you add them."
    };
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewFlashcard {
    /// The question. It must make sense alone: include the definitions or types it uses.
    pub question: String,
    /// The answer
    pub answer: String,
}

/// Arguments for log_learning.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogLearningInput {
    /// Codebase studied
    pub codebase: String,
    /// Topic covered
    pub topic: String,
    /// Summary of learning
    pub summary: String,
    /// Concept IDs covered
    #[serde(default)]
    pub concepts_covered: Option<Vec<String>>,
    /// New flashcards to create
    #[serde(default)]
    #[schemars(description = concat!("New flashcards to create. ", flashcard_rules!()))]
    pub new_flashcards: Option<Vec<NewFlashcard>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum QueryTarget {
    Concepts,
    Flashcards,
    Due,
    Summary,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueryFilter {
    #[serde(default)]
    pub mastery: Option<Mastery>,
    #[serde(default)]
    pub due_only: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Pagination {
    /// Start index
    #[serde(default)]
    pub offset: usize,
    /// Max items (1 to 50)
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = 50))]
    pub limit: usize,
}

impl Default for Pagination {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: default_limit(),
        }
    }
}

fn default_limit() -> usize {
    20
}

pub const MAX_PAGE_SIZE: usize = 50;

/// Arguments for query.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct QueryInput {
    /// What to query
    pub target: QueryTarget,
    #[serde(default)]
    pub filter: Option<QueryFilter>,
    #[serde(default)]
    pub pagination: Option<Pagination>,
}

/// Arguments for edit_flashcard.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditFlashcardInput {
    /// ID of the flashcard
    pub id: String,
    /// New question (leave out to keep the current one)
    #[serde(default)]
    #[schemars(description = concat!(
        "New question (leave out to keep the current one). ",
        flashcard_rules!()
    ))]
    pub question: Option<String>,
    /// New answer (leave out to keep the current one)
    #[serde(default)]
    pub answer: Option<String>,
}

/// Arguments for delete_flashcard.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteFlashcardInput {
    /// ID of the flashcard
    pub id: String,
}

/// Parse tool arguments. A failure is a `VALIDATION_ERROR` that goes back to
/// the model as a tool error, so the model can fix its call.
pub fn parse_input<T: serde::de::DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| AppError::validation(format!("Invalid input: {e}")))
}

fn require_non_empty(value: &str, what: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(AppError::validation(format!(
            "Invalid input: {what} required"
        )));
    }
    Ok(())
}

fn page<T: Clone>(items: &[T], offset: usize, limit: usize) -> Vec<T> {
    items.iter().skip(offset).take(limit).cloned().collect()
}

// === Handlers ===

#[derive(Debug, Clone)]
pub struct Tools {
    store: StateStore,
    sr: SpacedRepetition,
}

impl Tools {
    pub fn new(store: StateStore) -> Self {
        let sr = SpacedRepetition::new(store.config().max_interval_days);
        Self { store, sr }
    }

    pub fn store(&self) -> &StateStore {
        &self.store
    }

    /// `start_session`: a focused summary, not the full state.
    pub fn start_session(&self, today: Date) -> Result<Value> {
        let state = self.store.load()?;
        let (due_concepts, due_cards) = self.sr.due_reviews(&state, today);
        let due_count = due_concepts.len() + due_cards.len();

        Ok(json!({
            "summary": {
                "totalConcepts": state.concepts.len(),
                "conceptsByMastery": {
                    "notStarted": state.count_mastery(Mastery::NotStarted),
                    "exposed": state.count_mastery(Mastery::Exposed),
                    "internalized": state.count_mastery(Mastery::Internalized),
                },
                "totalFlashcards": state.flashcards.len(),
                "totalCodebases": state.codebases_studied.len(),
            },
            "dueReviews": {
                "count": due_count,
                "concepts": due_concepts.iter().take(10).map(|c| json!({
                    "id": c.id, "name": c.name, "mastery": c.mastery,
                })).collect::<Vec<_>>(),
                "flashcards": due_cards.iter().take(10).map(|f| json!({
                    "id": f.id, "question": take_chars(&f.question, 100),
                })).collect::<Vec<_>>(),
            },
            "recentSessions": state.session_log.iter().take(5).collect::<Vec<_>>(),
            "hint": if due_count > 0 {
                "You have reviews due. Consider reviewing before learning new material."
            } else {
                "No reviews due. Ready to learn something new!"
            },
        }))
    }

    /// `record_review`: update one concept or flashcard.
    pub fn record_review(&self, input: RecordReviewInput, today: Date) -> Result<Value> {
        require_non_empty(&input.id, "id")?;
        let sr = self.sr;
        match input.kind {
            ReviewKind::Concept => {
                let result = input.result.ok_or_else(|| {
                    AppError::validation("Invalid input: result: required for concept reviews")
                })?;
                self.store.with_state(|state| {
                    let concept = state
                        .find_concept_mut(&input.id)
                        .ok_or_else(|| AppError::concept_not_found(&input.id))?;
                    let review = sr.review_concept(concept, result, today);
                    concept.last_reviewed = Some(review.last_reviewed);
                    concept.times_reviewed = review.times_reviewed;
                    concept.review_due = Some(review.review_due);
                    concept.mastery = review.mastery;
                    Ok(json!({
                        "type": "concept",
                        "id": input.id,
                        "nextReview": review.review_due,
                        "mastery": review.mastery,
                        "timesReviewed": review.times_reviewed,
                    }))
                })
            }
            ReviewKind::Flashcard => {
                let ease = input.ease.ok_or_else(|| {
                    AppError::validation("Invalid input: ease: required for flashcard reviews")
                })?;
                self.store.with_state(|state| {
                    let card = state
                        .find_flashcard_mut(&input.id)
                        .ok_or_else(|| AppError::flashcard_not_found(&input.id))?;
                    let review = sr.review_flashcard(card, ease, today);
                    card.last_reviewed = Some(review.last_reviewed);
                    card.interval = review.interval;
                    card.ease = review.ease;
                    card.review_due = Some(review.review_due);
                    Ok(json!({
                        "type": "flashcard",
                        "id": input.id,
                        "nextReview": review.review_due,
                        "interval": review.interval,
                    }))
                })
            }
        }
    }

    /// `edit_flashcard`: replace the question, the answer, or both. The review
    /// schedule stays as it is.
    pub fn edit_flashcard(&self, input: EditFlashcardInput) -> Result<Value> {
        require_non_empty(&input.id, "id")?;
        if input.question.is_none() && input.answer.is_none() {
            return Err(AppError::validation(
                "Invalid input: give a new question, a new answer, or both",
            ));
        }
        if let Some(q) = &input.question {
            require_non_empty(q, "question")?;
        }
        if let Some(a) = &input.answer {
            require_non_empty(a, "answer")?;
        }
        self.store.with_state(|state| {
            let card = state
                .find_flashcard_mut(&input.id)
                .ok_or_else(|| AppError::flashcard_not_found(&input.id))?;
            if let Some(q) = input.question {
                card.question = q;
            }
            if let Some(a) = input.answer {
                card.answer = a;
            }
            tracing::info!(id = %card.id, "flashcard edited");
            Ok(json!({
                "edited": true,
                "id": card.id,
                "question": card.question,
                "answer": card.answer,
                "reviewDue": card.review_due,
            }))
        })
    }

    /// `delete_flashcard`: remove a card for good.
    pub fn delete_flashcard(&self, input: DeleteFlashcardInput) -> Result<Value> {
        require_non_empty(&input.id, "id")?;
        self.store.with_state(|state| {
            let card = state
                .remove_flashcard(&input.id)
                .ok_or_else(|| AppError::flashcard_not_found(&input.id))?;
            tracing::info!(id = %card.id, "flashcard deleted");
            Ok(json!({
                "deleted": true,
                "id": card.id,
                "question": card.question,
                "remainingFlashcards": state.flashcards.len(),
            }))
        })
    }

    /// `log_learning`: record the session, then write the session file.
    pub fn log_learning(&self, input: LogLearningInput, today: Date) -> Result<Value> {
        require_non_empty(&input.codebase, "codebase")?;
        require_non_empty(&input.topic, "topic")?;
        require_non_empty(&input.summary, "summary")?;
        let new_cards = input.new_flashcards.as_deref().unwrap_or_default();
        for (i, fc) in new_cards.iter().enumerate() {
            require_non_empty(&fc.question, &format!("newFlashcards[{i}].question"))?;
            require_non_empty(&fc.answer, &format!("newFlashcards[{i}].answer"))?;
        }
        let concepts = input.concepts_covered.as_deref().unwrap_or_default();
        let first_review = self.sr.initial_review_date(today);

        // 1. Pure state change, under the lock.
        let (changed, unknown, card_ids) = self.store.with_state(|state| {
            state.record_codebase_session(&input.codebase, &input.topic, today);
            state.add_session_log(
                format!("{today}: {} - {}", input.codebase, input.topic),
                MAX_SESSION_LOG,
            );
            let (changed, unknown) = state.mark_concepts_exposed(concepts, today, first_review);
            let card_ids: Vec<FlashcardId> = new_cards
                .iter()
                .map(|fc| {
                    let id = FlashcardId::generate();
                    state.flashcards.push(Flashcard {
                        id: id.clone(),
                        question: fc.question.clone(),
                        answer: fc.answer.clone(),
                        source: input.codebase.clone(),
                        last_reviewed: None,
                        interval: 1,
                        ease: FlashcardEase::Normal,
                        review_due: Some(today),
                    });
                    id
                })
                .collect();
            Ok((changed, unknown, card_ids))
        })?;

        // 2. Side effect: the session file, outside the transaction.
        let dir = self
            .store
            .config()
            .sessions_dir
            .join(non_empty_slug(&input.codebase, "untitled"));
        let path = dir.join(format!(
            "{today}-{}.md",
            non_empty_slug(&input.topic, "session")
        ));
        let concepts_md = if concepts.is_empty() {
            "- (none specified)".to_string()
        } else {
            concepts
                .iter()
                .map(|c| format!("- {c}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let content = format!(
            "# {topic} - {today}\n\n## Source\n{codebase}\n\n## Summary\n{summary}\n\n## Concepts Covered\n{concepts_md}\n",
            topic = input.topic,
            codebase = input.codebase,
            summary = input.summary,
        );
        write_atomic(&path, content.as_bytes())?;
        tracing::info!(codebase = %input.codebase, topic = %input.topic, "learning logged");

        let mut out = json!({
            "logged": true,
            "codebase": input.codebase,
            "topic": input.topic,
            "conceptsUpdated": changed.len(),
            "flashcardsCreated": card_ids.len(),
            "flashcardIds": card_ids,
        });
        if !unknown.is_empty() {
            out["unknownConcepts"] = json!(unknown);
        }
        out["sessionFile"] = json!(path.display().to_string());

        // 3. Side effect: commit the session with git. The session is already
        // saved, so a git failure is reported in the result, not as an error.
        if self.store.config().git_commit {
            out["git"] = self.commit_session(&input, today);
        }
        Ok(out)
    }

    /// Commit `state.json` and `sessions/`, and describe the result as JSON.
    fn commit_session(&self, input: &LogLearningInput, today: Date) -> Value {
        let dir = &self.store.config().learning_rust_dir;
        let subject = format!("Session {today}: {} - {}", input.codebase, input.topic);
        match git::commit_session(dir, &subject, &input.summary) {
            Ok(CommitOutcome::Committed { commit }) => {
                tracing::info!(%commit, "session committed");
                json!({ "committed": true, "commit": commit })
            }
            Ok(CommitOutcome::NothingToCommit) => {
                json!({ "committed": false, "reason": "nothing to commit" })
            }
            Ok(CommitOutcome::NotARepository) => {
                json!({ "committed": false, "reason": "not a git repository" })
            }
            Err(e) => {
                tracing::warn!(error = %e, "git commit failed");
                json!({ "committed": false, "error": e.to_string() })
            }
        }
    }

    /// `query`: paginated, filtered views of the state.
    pub fn query(&self, input: QueryInput, today: Date) -> Result<Value> {
        let Pagination { offset, limit } = input.pagination.unwrap_or_default();
        if !(1..=MAX_PAGE_SIZE).contains(&limit) {
            return Err(AppError::validation(format!(
                "Invalid input: pagination.limit: must be between 1 and {MAX_PAGE_SIZE}"
            )));
        }
        let filter = input.filter.unwrap_or_default();
        let due_only = filter.due_only.unwrap_or(false);
        let state = self.store.load()?;

        Ok(match input.target {
            QueryTarget::Concepts => {
                let items: Vec<_> = state
                    .concepts
                    .iter()
                    .filter(|c| filter.mastery.is_none_or(|m| c.mastery == m))
                    .filter(|c| !due_only || self.sr.is_due(c.review_due, today))
                    .collect();
                json!({
                    "total": items.len(),
                    "offset": offset,
                    "limit": limit,
                    "items": page(&items, offset, limit).iter().map(|c| json!({
                        "id": c.id,
                        "name": c.name,
                        "mastery": c.mastery,
                        "timesReviewed": c.times_reviewed,
                        "reviewDue": c.review_due,
                    })).collect::<Vec<_>>(),
                })
            }
            QueryTarget::Flashcards => {
                let items: Vec<_> = state
                    .flashcards
                    .iter()
                    .filter(|f| !due_only || self.sr.is_due(f.review_due, today))
                    .collect();
                json!({
                    "total": items.len(),
                    "offset": offset,
                    "limit": limit,
                    "items": page(&items, offset, limit).iter().map(|f| json!({
                        "id": f.id,
                        "question": f.question,
                        "answer": f.answer,
                        "interval": f.interval,
                        "reviewDue": f.review_due,
                    })).collect::<Vec<_>>(),
                })
            }
            QueryTarget::Due => {
                let (concepts, cards) = self.sr.due_reviews(&state, today);
                json!({
                    "concepts": page(&concepts, offset, limit).iter().map(|c| json!({
                        "id": c.id, "name": c.name, "mastery": c.mastery,
                    })).collect::<Vec<_>>(),
                    "flashcards": page(&cards, offset, limit).iter().map(|f| json!({
                        "id": f.id, "question": f.question, "answer": f.answer,
                    })).collect::<Vec<_>>(),
                    "totalDue": concepts.len() + cards.len(),
                })
            }
            QueryTarget::Summary => {
                let (_, due_cards) = self.sr.due_reviews(&state, today);
                json!({
                    "concepts": {
                        "total": state.concepts.len(),
                        "notStarted": state.count_mastery(Mastery::NotStarted),
                        "exposed": state.count_mastery(Mastery::Exposed),
                        "internalized": state.count_mastery(Mastery::Internalized),
                    },
                    "flashcards": {
                        "total": state.flashcards.len(),
                        "due": due_cards.len(),
                    },
                    "codebases": state.codebases_studied.iter().map(|cb| json!({
                        "name": cb.name,
                        "sessions": cb.sessions,
                        "lastSession": cb.last_session,
                    })).collect::<Vec<_>>(),
                    "recentSessions": state.session_log.iter().take(10).collect::<Vec<_>>(),
                })
            }
        })
    }
}

fn non_empty_slug(text: &str, fallback: &str) -> String {
    let slug = slugify(text);
    if slug.is_empty() {
        fallback.to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::error::ErrorCode;

    fn tools() -> (tempfile::TempDir, Tools) {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::new(StateStore::new(Config::for_dir(dir.path())));
        (dir, tools)
    }

    fn day(s: &str) -> Date {
        s.parse().unwrap()
    }

    // --- input parsing (ported from the zod schema tests) ---

    #[test]
    fn accepts_concept_and_flashcard_reviews() {
        let r: RecordReviewInput =
            parse_input(json!({"type": "concept", "id": "ownership", "result": "pass"})).unwrap();
        assert_eq!(r.kind, ReviewKind::Concept);
        assert_eq!(r.result, Some(ReviewResult::Pass));
        let r: RecordReviewInput =
            parse_input(json!({"type": "flashcard", "id": "abc", "ease": "easy"})).unwrap();
        assert_eq!(r.ease, Some(FlashcardEase::Easy));
    }

    #[test]
    fn rejects_bad_review_inputs() {
        let bad = [
            json!({"type": "concept", "id": "x", "result": "excellent"}),
            json!({"type": "invalid", "id": "x", "result": "pass"}),
            json!({"id": "x"}),
        ];
        for args in bad {
            let err = parse_input::<RecordReviewInput>(args).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationError);
        }
    }

    #[test]
    fn rejects_empty_review_id() {
        let (_d, t) = tools();
        let input = parse_input(json!({"type": "concept", "id": "", "result": "pass"})).unwrap();
        let err = t.record_review(input, Date::today()).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn query_inputs() {
        let q: QueryInput = parse_input(json!({"target": "concepts"})).unwrap();
        assert_eq!(q.target, QueryTarget::Concepts);
        let q: QueryInput = parse_input(json!({
            "target": "concepts",
            "filter": {"mastery": "exposed", "dueOnly": true},
            "pagination": {"offset": 10}
        }))
        .unwrap();
        assert_eq!(q.filter.as_ref().unwrap().mastery, Some(Mastery::Exposed));
        assert_eq!(q.pagination.as_ref().unwrap().limit, 20);
        assert!(parse_input::<QueryInput>(json!({"target": "invalid"})).is_err());
        assert!(
            parse_input::<QueryInput>(json!({"target": "due", "pagination": {"offset": -1}}))
                .is_err()
        );
    }

    #[test]
    fn query_rejects_limit_over_50() {
        let (_d, t) = tools();
        let q = parse_input(json!({"target": "concepts", "pagination": {"limit": 100}})).unwrap();
        assert_eq!(
            t.query(q, Date::today()).unwrap_err().code,
            ErrorCode::ValidationError
        );
    }

    // --- handlers ---

    #[test]
    fn start_session_on_fresh_state() {
        let (_d, t) = tools();
        let out = t.start_session(Date::today()).unwrap();
        assert_eq!(out["summary"]["totalConcepts"], 18);
        assert_eq!(out["summary"]["conceptsByMastery"]["notStarted"], 18);
        assert_eq!(out["dueReviews"]["count"], 0);
        assert_eq!(out["hint"], "No reviews due. Ready to learn something new!");
    }

    #[test]
    fn full_learning_workflow() {
        let (dir, t) = tools();
        let today = day("2024-03-01");

        let out = t
            .log_learning(
                parse_input(json!({
                    "codebase": "tokio",
                    "topic": "Async runtime internals",
                    "summary": "Task scheduling and work stealing",
                    "conceptsCovered": ["asyncawait-futures", "concurrency-threads-channels-sync-primitives", "nope"],
                    "newFlashcards": [{"question": "What is work stealing?", "answer": "Idle workers take tasks."}]
                }))
                .unwrap(),
                today,
            )
            .unwrap();
        assert_eq!(out["conceptsUpdated"], 2);
        assert_eq!(out["unknownConcepts"], json!(["nope"]));
        assert_eq!(out["flashcardsCreated"], 1);
        let session_file = dir
            .path()
            .join("sessions")
            .join("tokio")
            .join("2024-03-01-async-runtime-internals.md");
        assert_eq!(out["sessionFile"], session_file.display().to_string());
        let md = std::fs::read_to_string(&session_file).unwrap();
        assert!(md.starts_with("# Async runtime internals - 2024-03-01"));
        assert!(md.contains("- asyncawait-futures"));

        // The new flashcard is due today, the concepts tomorrow.
        let due = t
            .query(parse_input(json!({"target": "due"})).unwrap(), today)
            .unwrap();
        assert_eq!(due["totalDue"], 1);
        let due = t
            .query(
                parse_input(json!({"target": "due"})).unwrap(),
                today.add_days(1),
            )
            .unwrap();
        assert_eq!(due["totalDue"], 3);

        let card_id = out["flashcardIds"][0].as_str().unwrap().to_string();
        let r = t
            .record_review(
                parse_input(json!({"type": "flashcard", "id": card_id, "ease": "easy"})).unwrap(),
                today,
            )
            .unwrap();
        assert_eq!(r["interval"], 3);
        assert_eq!(r["nextReview"], "2024-03-04");

        let r = t
            .record_review(
                parse_input(
                    json!({"type": "concept", "id": "asyncawait-futures", "result": "pass"}),
                )
                .unwrap(),
                today.add_days(1),
            )
            .unwrap();
        assert_eq!(r["timesReviewed"], 1);
        assert_eq!(r["nextReview"], "2024-03-04");

        let summary = t
            .query(parse_input(json!({"target": "summary"})).unwrap(), today)
            .unwrap();
        assert_eq!(summary["concepts"]["exposed"], 2);
        assert_eq!(summary["codebases"][0]["name"], "tokio");
        assert_eq!(
            summary["recentSessions"][0],
            "2024-03-01: tokio - Async runtime internals"
        );

        let exposed = t
            .query(
                parse_input(json!({"target": "concepts", "filter": {"mastery": "exposed"}, "pagination": {"limit": 1}}))
                    .unwrap(),
                today,
            )
            .unwrap();
        assert_eq!(exposed["total"], 2);
        assert_eq!(exposed["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn review_of_unknown_items_fails() {
        let (_d, t) = tools();
        let err = t
            .record_review(
                parse_input(json!({"type": "concept", "id": "nope", "result": "pass"})).unwrap(),
                Date::today(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ConceptNotFound);
        let err = t
            .record_review(
                parse_input(json!({"type": "flashcard", "id": "nope", "ease": "hard"})).unwrap(),
                Date::today(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::FlashcardNotFound);
    }

    #[test]
    fn review_needs_result_or_ease() {
        let (_d, t) = tools();
        let err = t
            .record_review(
                parse_input(json!({"type": "concept", "id": "generics"})).unwrap(),
                Date::today(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn log_learning_commits_in_a_git_repository() {
        let (dir, t) = tools();
        crate::git::tests::init_repo(dir.path());
        let out = t
            .log_learning(
                parse_input(
                    json!({"codebase": "none", "topic": "Lifetimes", "summary": "Elision"}),
                )
                .unwrap(),
                day("2024-03-01"),
            )
            .unwrap();
        assert_eq!(out["git"]["committed"], true);
        let message = crate::git::tests::git_stdout(dir.path(), &["log", "-1", "--format=%B"]);
        assert_eq!(
            message.trim(),
            "Session 2024-03-01: none - Lifetimes\n\nElision"
        );
    }

    #[test]
    fn log_learning_outside_git_still_logs() {
        let (_d, t) = tools();
        let out = t
            .log_learning(
                parse_input(json!({"codebase": "c", "topic": "t", "summary": "s"})).unwrap(),
                Date::today(),
            )
            .unwrap();
        assert_eq!(out["logged"], true);
        assert_eq!(out["git"]["reason"], "not a git repository");
    }

    /// Log one session with one card and return the card's ID.
    fn one_card(t: &Tools, today: Date) -> String {
        let out = t
            .log_learning(
                parse_input(json!({
                    "codebase": "c", "topic": "t", "summary": "s",
                    "newFlashcards": [{"question": "Old Q?", "answer": "Old A."}]
                }))
                .unwrap(),
                today,
            )
            .unwrap();
        out["flashcardIds"][0].as_str().unwrap().to_string()
    }

    fn cards(t: &Tools, today: Date) -> Value {
        t.query(parse_input(json!({"target": "flashcards"})).unwrap(), today)
            .unwrap()
    }

    #[test]
    fn edit_flashcard_changes_text_and_keeps_schedule() {
        let (_d, t) = tools();
        let today = day("2024-03-01");
        let id = one_card(&t, today);
        t.record_review(
            parse_input(json!({"type": "flashcard", "id": id, "ease": "easy"})).unwrap(),
            today,
        )
        .unwrap();

        // Only the answer.
        let out = t
            .edit_flashcard(parse_input(json!({"id": id, "answer": "New A."})).unwrap())
            .unwrap();
        assert_eq!(out["question"], "Old Q?");
        assert_eq!(out["answer"], "New A.");
        assert_eq!(out["reviewDue"], "2024-03-04");

        // Only the question.
        t.edit_flashcard(parse_input(json!({"id": id, "question": "New Q?"})).unwrap())
            .unwrap();
        let card = &cards(&t, today)["items"][0];
        assert_eq!(card["question"], "New Q?");
        assert_eq!(card["answer"], "New A.");
        assert_eq!(card["interval"], 3);
        assert_eq!(card["reviewDue"], "2024-03-04");
    }

    #[test]
    fn edit_flashcard_rejects_bad_input() {
        let (_d, t) = tools();
        let id = one_card(&t, Date::today());
        for args in [
            json!({"id": id}),
            json!({"id": id, "question": "  "}),
            json!({"id": id, "answer": ""}),
            json!({"id": "", "question": "Q?"}),
        ] {
            let err = t
                .edit_flashcard(parse_input(args.clone()).unwrap())
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationError, "{args}");
        }
        let err = t
            .edit_flashcard(parse_input(json!({"id": "nope", "question": "Q?"})).unwrap())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::FlashcardNotFound);
        // Nothing changed.
        assert_eq!(cards(&t, Date::today())["items"][0]["question"], "Old Q?");
    }

    #[test]
    fn delete_flashcard_removes_only_that_card() {
        let (_d, t) = tools();
        let today = Date::today();
        let keep = one_card(&t, today);
        let gone = one_card(&t, today);

        let out = t
            .delete_flashcard(parse_input(json!({"id": gone})).unwrap())
            .unwrap();
        assert_eq!(out["deleted"], true);
        assert_eq!(out["question"], "Old Q?");
        assert_eq!(out["remainingFlashcards"], 1);

        let list = cards(&t, today);
        assert_eq!(list["total"], 1);
        assert_eq!(list["items"][0]["id"], keep);

        // A second delete, or an unknown ID, is "not found".
        let err = t
            .delete_flashcard(parse_input(json!({"id": gone})).unwrap())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::FlashcardNotFound);
        let err = t
            .delete_flashcard(parse_input(json!({"id": ""})).unwrap())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn log_learning_rejects_empty_codebase() {
        let (_d, t) = tools();
        let err = t
            .log_learning(
                parse_input(json!({"codebase": "", "topic": "t", "summary": "s"})).unwrap(),
                Date::today(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }
}

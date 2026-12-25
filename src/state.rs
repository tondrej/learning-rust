//! Loading, saving and changing the learning state.
//!
//! [`StateStore::with_state`] is the only way to change the state on disk. It
//! takes an exclusive lock on `state.json.lock`, loads the state, runs your
//! closure on it, and saves the result atomically (write to a temporary file,
//! then rename). If the closure returns an error, nothing is written.
//!
//! Do side effects (such as writing session files) outside `with_state`.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use crate::config::Config;
use crate::error::{AppError, Result};
use crate::model::{CodebaseStudied, Concept, ConceptId, Date, Flashcard, LearningState, Mastery};

/// How many times to retry a busy lock, and how long to wait each time.
const LOCK_BACKOFF_MS: &[u64] = &[100, 200, 400, 800, 1000];

/// How many session log entries to keep.
pub const MAX_SESSION_LOG: usize = 20;

#[derive(Debug, Clone)]
pub struct StateStore {
    config: Config,
}

impl StateStore {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Load the state. Creates the default state file when there is none.
    pub fn load(&self) -> Result<LearningState> {
        if let Some(state) = self.read()? {
            return Ok(state);
        }
        // Create the default under the lock, so two callers do not race.
        let _lock = self.lock()?;
        self.read_or_create()
    }

    /// Read `state.json`, or `None` when it does not exist.
    fn read(&self) -> Result<Option<LearningState>> {
        let path = &self.config.state_file;
        match fs::read_to_string(path) {
            Ok(content) => LearningState::from_json(&content).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AppError::io(
                format!("Failed to read file: {}", path.display()),
                e,
            )),
        }
    }

    /// Read the state, or write and return the default. Call with the lock held.
    fn read_or_create(&self) -> Result<LearningState> {
        if let Some(state) = self.read()? {
            return Ok(state);
        }
        tracing::info!(path = %self.config.state_file.display(), "state file not found, creating default state");
        let state = LearningState::default_state(Date::today());
        self.save(&state)?;
        Ok(state)
    }

    /// Validate and save the state. Sets `lastUpdated` to today.
    pub fn save(&self, state: &LearningState) -> Result<()> {
        let mut state = state.clone();
        state.last_updated = Date::today();
        state
            .validate()
            .map_err(|e| AppError::state_write(format!("Validation failed: {}", e.message)))?;
        let json = serde_json::to_string_pretty(&state).map_err(AppError::state_write)?;
        write_atomic(&self.config.state_file, json.as_bytes())
            .map_err(|e| AppError::state_write(e.message))
    }

    /// Run `f` on the state under an exclusive file lock and save the result.
    pub fn with_state<T>(&self, f: impl FnOnce(&mut LearningState) -> Result<T>) -> Result<T> {
        let _lock = self.lock()?;
        let mut state = self.read_or_create()?;
        let out = f(&mut state)?;
        self.save(&state)?;
        Ok(out)
    }

    /// Take the lock on `state.json.lock`. The lock is released when the
    /// returned file is dropped, also when the process dies.
    fn lock(&self) -> Result<File> {
        let lock_path = self.config.state_file.with_extension("json.lock");
        if let Some(dir) = lock_path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                AppError::io(format!("Failed to create directory: {}", dir.display()), e)
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| {
                AppError::io(
                    format!("Failed to open lock file: {}", lock_path.display()),
                    e,
                )
            })?;

        let mut waits = LOCK_BACKOFF_MS.iter();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => match waits.next() {
                    Some(ms) => thread::sleep(Duration::from_millis(*ms)),
                    None => {
                        tracing::warn!(path = %lock_path.display(), "state file locked by another process");
                        return Err(AppError::state_locked());
                    }
                },
                Err(TryLockError::Error(e)) => {
                    return Err(AppError::io("Failed to lock state file", e));
                }
            }
        }
    }
}

/// Write a file so that readers never see half of it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)
        .map_err(|e| AppError::io(format!("Failed to create directory: {}", dir.display()), e))?;
    // A unique temporary name, so parallel writers never share one.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".{}.{n}.tmp", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp_name);
    let write = || -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        AppError::io(format!("Failed to write file: {}", path.display()), e)
    })
}

// === Pure state changes ===

impl LearningState {
    pub fn find_concept(&self, id: &str) -> Option<&Concept> {
        self.concepts.iter().find(|c| c.id == *id)
    }

    pub fn find_concept_mut(&mut self, id: &str) -> Option<&mut Concept> {
        self.concepts.iter_mut().find(|c| c.id == *id)
    }

    pub fn find_flashcard_mut(&mut self, id: &str) -> Option<&mut Flashcard> {
        self.flashcards.iter_mut().find(|f| f.id == *id)
    }

    /// Remove the flashcard with this ID and return it, or `None` if there is
    /// no such card.
    pub fn remove_flashcard(&mut self, id: &str) -> Option<Flashcard> {
        let index = self.flashcards.iter().position(|f| f.id == *id)?;
        Some(self.flashcards.remove(index))
    }

    /// Count one more session for `codebase` (case-insensitive) and add
    /// `topic` to its focus areas.
    pub fn record_codebase_session(&mut self, codebase: &str, topic: &str, date: Date) {
        let key = codebase.to_lowercase();
        match self
            .codebases_studied
            .iter_mut()
            .find(|cb| cb.name.to_lowercase() == key)
        {
            Some(cb) => {
                cb.sessions += 1;
                cb.last_session = date;
                if cb.focus_areas.is_empty() {
                    cb.focus_areas = topic.to_string();
                } else if !cb.focus_areas.contains(topic) {
                    cb.focus_areas = format!("{}, {topic}", cb.focus_areas);
                }
            }
            None => self.codebases_studied.push(CodebaseStudied {
                name: codebase.to_string(),
                sessions: 1,
                last_session: date,
                focus_areas: topic.to_string(),
            }),
        }
    }

    /// Put `entry` first in the session log and keep the newest `max` entries.
    pub fn add_session_log(&mut self, entry: String, max: usize) {
        self.session_log.insert(0, entry);
        self.session_log.truncate(max);
    }

    /// Mark not-started concepts as exposed. Returns the IDs that changed and
    /// the IDs that do not exist.
    pub fn mark_concepts_exposed(
        &mut self,
        ids: &[String],
        today: Date,
        first_review: Date,
    ) -> (Vec<ConceptId>, Vec<String>) {
        let mut changed = Vec::new();
        let mut unknown = Vec::new();
        for id in ids {
            match self.find_concept_mut(id) {
                Some(c) if c.mastery == Mastery::NotStarted => {
                    c.mastery = Mastery::Exposed;
                    c.first_seen.get_or_insert(today);
                    c.review_due = Some(first_review);
                    changed.push(c.id.clone());
                }
                Some(_) => {}
                None => unknown.push(id.clone()),
            }
        }
        (changed, unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::new(Config::for_dir(dir.path()));
        (dir, store)
    }

    #[test]
    fn load_creates_default_state() {
        let (_dir, store) = store();
        let state = store.load().unwrap();
        assert_eq!(state.concepts.len(), 18);
        assert!(store.config().state_file.exists());
    }

    #[test]
    fn with_state_saves_changes() {
        let (_dir, store) = store();
        store
            .with_state(|s| {
                s.misconceptions.push("moves copy data".into());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store.load().unwrap().misconceptions,
            vec!["moves copy data"]
        );
    }

    #[test]
    fn with_state_writes_nothing_on_error() {
        let (_dir, store) = store();
        store.load().unwrap();
        let err = store
            .with_state(|s| -> Result<()> {
                s.misconceptions.push("x".into());
                Err(AppError::concept_not_found("nope"))
            })
            .unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::ConceptNotFound);
        assert!(store.load().unwrap().misconceptions.is_empty());
    }

    #[test]
    fn invalid_json_is_a_parse_error() {
        let (_dir, store) = store();
        fs::write(&store.config().state_file, "{ not json").unwrap();
        let err = store.load().unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::StateParseError);
    }

    #[test]
    fn codebase_sessions_are_counted_case_insensitively() {
        let t: Date = "2024-01-10".parse().unwrap();
        let mut s = LearningState::default_state(t);
        s.record_codebase_session("tokio", "runtime", t);
        s.record_codebase_session("Tokio", "channels", t.add_days(1));
        s.record_codebase_session("tokio", "runtime", t.add_days(2));
        assert_eq!(s.codebases_studied.len(), 1);
        let cb = &s.codebases_studied[0];
        assert_eq!(cb.sessions, 3);
        assert_eq!(cb.focus_areas, "runtime, channels");
        assert_eq!(cb.last_session, t.add_days(2));
    }

    #[test]
    fn session_log_keeps_newest_first() {
        let mut s = LearningState::default_state(Date::today());
        for i in 0..25 {
            s.add_session_log(format!("entry {i}"), MAX_SESSION_LOG);
        }
        assert_eq!(s.session_log.len(), 20);
        assert_eq!(s.session_log[0], "entry 24");
    }

    #[test]
    fn remove_flashcard_returns_the_card() {
        let mut s = LearningState::default_state(Date::today());
        for q in ["q1", "q2", "q3"] {
            s.flashcards.push(Flashcard {
                id: crate::model::FlashcardId::new(q.replace('q', "id")).unwrap(),
                question: q.into(),
                answer: "a".into(),
                source: "s".into(),
                last_reviewed: None,
                interval: 1,
                ease: crate::model::FlashcardEase::Normal,
                review_due: None,
            });
        }
        let removed = s.remove_flashcard("id2").unwrap();
        assert_eq!(removed.question, "q2");
        let left: Vec<_> = s.flashcards.iter().map(|f| f.question.as_str()).collect();
        assert_eq!(left, ["q1", "q3"]);
        assert!(s.remove_flashcard("id2").is_none());
    }

    #[test]
    fn mark_exposed_only_changes_not_started() {
        let t: Date = "2024-01-10".parse().unwrap();
        let mut s = LearningState::default_state(t);
        s.find_concept_mut("generics").unwrap().mastery = Mastery::Internalized;
        let ids = vec![
            "ownership-borrowing".to_string(),
            "generics".into(),
            "nope".into(),
        ];
        let (changed, unknown) = s.mark_concepts_exposed(&ids, t, t.add_days(1));
        assert_eq!(changed.len(), 1);
        assert_eq!(unknown, vec!["nope"]);
        let c = s.find_concept("ownership-borrowing").unwrap();
        assert_eq!(c.mastery, Mastery::Exposed);
        assert_eq!(c.first_seen, Some(t));
        assert_eq!(c.review_due, Some(t.add_days(1)));
        assert_eq!(
            s.find_concept("generics").unwrap().mastery,
            Mastery::Internalized
        );
    }
}

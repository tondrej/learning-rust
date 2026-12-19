//! Domain types for the learning state (`state.json`).
//!
//! The JSON layout is the same as in the TypeScript version, so an existing
//! `state.json` keeps working. Newtypes keep concept IDs, flashcard IDs and
//! dates apart at compile time, and [`LearningState::validate`] checks the
//! rules that serde cannot express.

use std::fmt;
use std::str::FromStr;

use jiff::civil;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{AppError, Result};

// === Date ===

/// A calendar date, always written as `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(civil::Date);

impl Date {
    /// Today's date in UTC (the TypeScript version also used UTC).
    pub fn today() -> Self {
        Self(
            jiff::Timestamp::now()
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .date(),
        )
    }

    pub fn new(year: i16, month: i8, day: i8) -> Result<Self> {
        civil::Date::new(year, month, day)
            .map(Self)
            .map_err(|e| AppError::validation(format!("Invalid date: {e}")))
    }

    /// The date `days` days later (or earlier, when `days` is negative).
    pub fn add_days(self, days: i64) -> Self {
        let span = jiff::Span::new().days(days);
        Self(self.0.checked_add(span).unwrap_or(self.0))
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.strftime("%Y-%m-%d"))
    }
}

impl FromStr for Date {
    type Err = AppError;

    /// Accepts only `YYYY-MM-DD` with a real calendar date.
    fn from_str(s: &str) -> Result<Self> {
        let b = s.as_bytes();
        let shape_ok = b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
        if !shape_ok {
            return Err(AppError::validation(format!(
                "Invalid date format: {s}. Expected YYYY-MM-DD"
            )));
        }
        let year = s[0..4].parse().expect("checked digits");
        let month = s[5..7].parse().expect("checked digits");
        let day = s[8..10].parse().expect("checked digits");
        Date::new(year, month, day).map_err(|_| AppError::validation(format!("Invalid date: {s}")))
    }
}

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

// === IDs ===

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Make an ID. Empty IDs are refused.
            pub fn new(raw: impl Into<String>) -> Result<Self> {
                let raw = raw.into();
                if raw.is_empty() {
                    return Err(AppError::validation(concat!(stringify!($name), " cannot be empty")));
                }
                Ok(Self(raw))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }
    };
}

string_id!(
    /// The ID of a concept, a slug such as `ownership-borrowing`.
    ConceptId
);
string_id!(
    /// The ID of a flashcard: 8 hex characters from a UUID.
    FlashcardId
);

impl FlashcardId {
    /// A new random 8-character ID.
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().simple().to_string()[..8].to_string())
    }
}

// === Enums ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Mastery {
    NotStarted,
    Exposed,
    Internalized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReviewResult {
    Pass,
    Partial,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FlashcardEase {
    Easy,
    Normal,
    Hard,
}

impl FlashcardEase {
    /// How much a review with this ease grows the interval.
    pub fn multiplier(self) -> f64 {
        match self {
            FlashcardEase::Easy => 2.5,
            FlashcardEase::Normal => 2.0,
            FlashcardEase::Hard => 1.5,
        }
    }
}

// === Domain types ===

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Concept {
    pub id: ConceptId,
    pub name: String,
    pub mastery: Mastery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<ConceptId>,
    pub first_seen: Option<Date>,
    pub last_reviewed: Option<Date>,
    pub times_reviewed: u32,
    pub review_due: Option<Date>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flashcard {
    pub id: FlashcardId,
    pub question: String,
    pub answer: String,
    pub source: String,
    pub last_reviewed: Option<Date>,
    pub interval: u32,
    pub ease: FlashcardEase,
    pub review_due: Option<Date>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodebaseStudied {
    pub name: String,
    pub sessions: u32,
    pub last_session: Date,
    pub focus_areas: String,
}

/// The whole learning state, as stored in `state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearningState {
    pub version: u32,
    pub last_updated: Date,
    pub concepts: Vec<Concept>,
    pub misconceptions: Vec<String>,
    pub flashcards: Vec<Flashcard>,
    pub codebases_studied: Vec<CodebaseStudied>,
    pub session_log: Vec<String>,
}

pub const CURRENT_STATE_VERSION: u32 = 1;

impl LearningState {
    /// Parse and validate `state.json` content.
    pub fn from_json(content: &str) -> Result<Self> {
        let state: LearningState = serde_json::from_str(content).map_err(|e| {
            if e.is_syntax() || e.is_eof() {
                AppError::state_parse(format!("Invalid JSON format: {e}"))
            } else {
                AppError::state_parse(format!("Validation failed: {e}"))
            }
        })?;
        state
            .validate()
            .map_err(|e| AppError::state_parse(format!("Validation failed: {}", e.message)))?;
        Ok(state)
    }

    /// Check the rules that the types alone do not enforce.
    pub fn validate(&self) -> Result<()> {
        let fail = |msg: String| Err(AppError::validation(msg));
        if self.version == 0 {
            return fail("version must be positive".into());
        }
        for (i, c) in self.concepts.iter().enumerate() {
            if c.id.as_str().is_empty() {
                return fail(format!("concepts[{i}].id must not be empty"));
            }
            if c.name.is_empty() {
                return fail(format!("concepts[{i}].name must not be empty"));
            }
        }
        for (i, f) in self.flashcards.iter().enumerate() {
            if f.id.as_str().is_empty() {
                return fail(format!("flashcards[{i}].id must not be empty"));
            }
            if f.question.is_empty() || f.answer.is_empty() {
                return fail(format!("flashcards[{i}] needs a question and an answer"));
            }
            if f.interval == 0 {
                return fail(format!("flashcards[{i}].interval must be positive"));
            }
        }
        for (i, cb) in self.codebases_studied.iter().enumerate() {
            if cb.name.is_empty() {
                return fail(format!("codebasesStudied[{i}].name must not be empty"));
            }
            if cb.sessions == 0 {
                return fail(format!("codebasesStudied[{i}].sessions must be positive"));
            }
        }
        Ok(())
    }

    /// A fresh state with the default list of Rust concepts.
    pub fn default_state(today: Date) -> Self {
        Self {
            version: CURRENT_STATE_VERSION,
            last_updated: today,
            concepts: default_concepts(),
            misconceptions: Vec::new(),
            flashcards: Vec::new(),
            codebases_studied: Vec::new(),
            session_log: Vec::new(),
        }
    }

    pub fn count_mastery(&self, mastery: Mastery) -> usize {
        self.concepts
            .iter()
            .filter(|c| c.mastery == mastery)
            .count()
    }
}

fn default_concepts() -> Vec<Concept> {
    const CONCEPTS: &[(&str, Option<&str>)] = &[
        ("Ownership & Borrowing", None),
        ("Lifetimes", Some("ownership-borrowing")),
        ("References & Borrowing Rules", None),
        ("Error Handling (Result, ?, thiserror, anyhow)", None),
        ("Traits (definition, impl, bounds, objects)", None),
        ("Generics", None),
        ("Iterators & Closures", None),
        ("Smart Pointers (Box, Rc, Arc, RefCell)", None),
        ("Concurrency (threads, channels, sync primitives)", None),
        ("Async/Await & Futures", None),
        ("Macros (declarative)", None),
        ("Macros (procedural)", None),
        ("Unsafe Rust", None),
        ("FFI", None),
        ("Serde Patterns", None),
        ("Type State Pattern", None),
        ("Builder Pattern", None),
        ("Newtype Pattern", None),
    ];
    CONCEPTS
        .iter()
        .map(|(name, blocked_by)| Concept {
            id: ConceptId(crate::text::slugify(name)),
            name: (*name).to_string(),
            mastery: Mastery::NotStarted,
            blocked_by: blocked_by.map(|b| ConceptId(b.to_string())),
            first_seen: None,
            last_reviewed: None,
            times_reviewed: 0,
            review_due: None,
            notes: String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_accepts_yyyy_mm_dd() {
        let d: Date = "2024-01-15".parse().unwrap();
        assert_eq!(d.to_string(), "2024-01-15");
    }

    #[test]
    fn date_rejects_other_formats() {
        for bad in [
            "2024/01/15",
            "01-15-2024",
            "2024-1-15",
            "invalid",
            "20240115",
            "2024-13-01",
        ] {
            assert!(bad.parse::<Date>().is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn date_add_days_crosses_month_and_year() {
        let d: Date = "2024-12-30".parse().unwrap();
        assert_eq!(d.add_days(3).to_string(), "2025-01-02");
        assert_eq!(d.add_days(-30).to_string(), "2024-11-30");
    }

    #[test]
    fn today_is_formatted() {
        let s = Date::today().to_string();
        assert_eq!(s.len(), 10);
        assert!(s.parse::<Date>().is_ok());
    }

    #[test]
    fn ids_refuse_empty() {
        assert!(ConceptId::new("").is_err());
        assert!(FlashcardId::new("").is_err());
        assert_eq!(ConceptId::new("x").unwrap().as_str(), "x");
    }

    #[test]
    fn generated_flashcard_ids_are_unique_and_8_chars() {
        let a = FlashcardId::generate();
        let b = FlashcardId::generate();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 8);
    }

    #[test]
    fn default_state_has_18_concepts() {
        let s = LearningState::default_state(Date::today());
        assert_eq!(s.concepts.len(), 18);
        assert_eq!(s.concepts[0].id.as_str(), "ownership-borrowing");
        assert_eq!(
            s.concepts[1].blocked_by.as_ref().unwrap().as_str(),
            "ownership-borrowing"
        );
        s.validate().unwrap();
    }

    #[test]
    fn parses_valid_state() {
        let json = r#"{
            "version": 1,
            "lastUpdated": "2024-01-20",
            "concepts": [{
                "id": "ownership-borrowing", "name": "Ownership & Borrowing",
                "mastery": "exposed", "firstSeen": "2024-01-15", "lastReviewed": null,
                "timesReviewed": 0, "reviewDue": null, "notes": ""
            }],
            "misconceptions": [],
            "flashcards": [{
                "id": "a1b2c3d4", "question": "Q?", "answer": "A.", "source": "test",
                "lastReviewed": null, "interval": 4, "ease": "normal", "reviewDue": "2024-01-24"
            }],
            "codebasesStudied": [],
            "sessionLog": []
        }"#;
        let s = LearningState::from_json(json).unwrap();
        assert_eq!(s.concepts[0].mastery, Mastery::Exposed);
        assert_eq!(s.flashcards[0].ease, FlashcardEase::Normal);
    }

    #[test]
    fn rejects_invalid_date_in_state() {
        let json = r#"{
            "version": 1, "lastUpdated": "01/20/2024", "concepts": [],
            "misconceptions": [], "flashcards": [], "codebasesStudied": [], "sessionLog": []
        }"#;
        let err = LearningState::from_json(json).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::StateParseError);
    }

    #[test]
    fn rejects_zero_interval() {
        let mut s = LearningState::default_state(Date::today());
        s.flashcards.push(Flashcard {
            id: FlashcardId::generate(),
            question: "q".into(),
            answer: "a".into(),
            source: "s".into(),
            last_reviewed: None,
            interval: 0,
            ease: FlashcardEase::Normal,
            review_due: None,
        });
        assert!(s.validate().is_err());
    }

    #[test]
    fn round_trips_json_layout() {
        let s = LearningState::default_state("2024-01-01".parse().unwrap());
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["lastUpdated"], "2024-01-01");
        assert_eq!(json["concepts"][0]["mastery"], "not-started");
        assert!(json["concepts"][0].get("blockedBy").is_none());
        assert_eq!(json["concepts"][1]["blockedBy"], "ownership-borrowing");
        assert!(json["concepts"][0]["firstSeen"].is_null());
    }
}

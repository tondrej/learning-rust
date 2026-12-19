//! `rust-learning migrate`: convert the old `state.md` to `state.json`.
//!
//! Both files are backed up first (`*.backup.<unix-millis>`).

use std::fs;
use std::path::Path;

use crate::error::{AppError, Result};
use crate::model::{Concept, ConceptId, Date, LearningState, Mastery};
use crate::text::slugify;

/// Parse the markdown state format.
pub fn parse_markdown_state(content: &str, today: Date) -> Result<LearningState> {
    let mut state = LearningState::default_state(today);
    state.concepts.clear();

    let mut section = "";
    let mut current: Option<Concept> = None;

    for line in content.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            section = heading.trim();
            continue;
        }
        if let Some(date) = line.strip_prefix("Last updated:") {
            if let Ok(d) = date.trim().parse() {
                state.last_updated = d;
            }
            continue;
        }

        match section {
            "Concepts" => {
                if let Some(name) = line.strip_prefix("### ") {
                    state.concepts.extend(current.take());
                    let name = name.trim().to_string();
                    current = Some(Concept {
                        id: ConceptId::new(slugify(&name)).map_err(|_| {
                            AppError::validation(format!(
                                "Concept name gives an empty ID: {name:?}"
                            ))
                        })?,
                        name,
                        mastery: Mastery::NotStarted,
                        blocked_by: None,
                        first_seen: None,
                        last_reviewed: None,
                        times_reviewed: 0,
                        review_due: None,
                        notes: String::new(),
                    });
                } else if let (Some(concept), Some((key, value))) =
                    (current.as_mut(), parse_field(line))
                {
                    apply_field(concept, &key, value)?;
                }
            }
            "Session Log" => {
                if let Some(entry) = line.strip_prefix("- ") {
                    state.session_log.push(entry.trim().to_string());
                }
            }
            _ => {}
        }
    }
    state.concepts.extend(current);
    state.validate()?;
    Ok(state)
}

/// `- **Key**: value` → `(key in lowercase, Some(value))`; `—` or empty → `None`.
fn parse_field(line: &str) -> Option<(String, Option<&str>)> {
    let rest = line.strip_prefix("- **")?;
    let (key, value) = rest.split_once("**:")?;
    let value = value.trim();
    let value = (!value.is_empty() && value != "—").then_some(value);
    Some((key.to_lowercase(), value))
}

fn apply_field(c: &mut Concept, key: &str, value: Option<&str>) -> Result<()> {
    let date = |v: Option<&str>| -> Result<Option<Date>> {
        v.map(|s| {
            s.parse().map_err(|_| {
                AppError::validation(format!(
                    "Concept {:?}: invalid date {s:?} for {key}",
                    c.name
                ))
            })
        })
        .transpose()
    };
    match key {
        "mastery" => {
            c.mastery = match value.unwrap_or("not-started") {
                "not-started" => Mastery::NotStarted,
                "exposed" => Mastery::Exposed,
                "internalized" => Mastery::Internalized,
                other => {
                    return Err(AppError::validation(format!(
                        "Concept {:?}: unknown mastery {other:?}",
                        c.name
                    )));
                }
            }
        }
        "blocked by" => c.blocked_by = value.and_then(|v| ConceptId::new(slugify(v)).ok()),
        "first seen" => c.first_seen = date(value)?,
        "last reviewed" => c.last_reviewed = date(value)?,
        "review due" => c.review_due = date(value)?,
        "times reviewed" => c.times_reviewed = value.and_then(|v| v.parse().ok()).unwrap_or(0),
        "notes" => c.notes = value.unwrap_or_default().to_string(),
        _ => {}
    }
    Ok(())
}

/// What [`run`] did.
#[derive(Debug)]
pub enum Outcome {
    NothingToMigrate,
    Migrated {
        concepts: usize,
        flashcards: usize,
        sessions: usize,
    },
}

/// Migrate `dir/state.md` to `dir/state.json`, with backups.
pub fn run(dir: &Path) -> Result<Outcome> {
    let md_path = dir.join("state.md");
    let json_path = dir.join("state.json");
    if !md_path.exists() {
        return Ok(Outcome::NothingToMigrate);
    }
    let stamp = jiff::Timestamp::now().as_millisecond();
    let backup = |path: &Path| -> Result<()> {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".backup.{stamp}"));
        fs::copy(path, &name)
            .map_err(|e| AppError::io(format!("Failed to back up {}", path.display()), e))?;
        println!("Backup created: {}", Path::new(&name).display());
        Ok(())
    };

    if json_path.exists() {
        println!("state.json already exists, backing it up");
        backup(&json_path)?;
    }
    let markdown = fs::read_to_string(&md_path)
        .map_err(|e| AppError::io(format!("Failed to read {}", md_path.display()), e))?;
    let state = parse_markdown_state(&markdown, Date::today())?;
    let json = serde_json::to_string_pretty(&state).map_err(AppError::state_write)?;
    crate::state::write_atomic(&json_path, json.as_bytes())?;
    backup(&md_path)?;

    Ok(Outcome::Migrated {
        concepts: state.concepts.len(),
        flashcards: state.flashcards.len(),
        sessions: state.session_log.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Rust Learning State

Last updated: 2026-01-22

## Concepts

### Ownership & Borrowing
- **Mastery**: exposed
- **First seen**: 2026-01-10
- **Last reviewed**: —
- **Times reviewed**: 2
- **Review due**: 2026-01-25
- **Notes**: Moves are clear

### Lifetimes
- **Mastery**: not-started
- **Blocked by**: Ownership & Borrowing
- **First seen**: —
- **Times reviewed**: 0
- **Notes**:

## Session Log

- 2026-01-20: tokio - runtime
";

    #[test]
    fn parses_concepts_and_sessions() {
        let s = parse_markdown_state(SAMPLE, "2026-02-01".parse().unwrap()).unwrap();
        assert_eq!(s.last_updated.to_string(), "2026-01-22");
        assert_eq!(s.concepts.len(), 2);
        let c = &s.concepts[0];
        assert_eq!(c.id.as_str(), "ownership-borrowing");
        assert_eq!(c.mastery, Mastery::Exposed);
        assert_eq!(c.times_reviewed, 2);
        assert_eq!(c.first_seen.unwrap().to_string(), "2026-01-10");
        assert!(c.last_reviewed.is_none());
        assert_eq!(c.notes, "Moves are clear");
        assert_eq!(
            s.concepts[1].blocked_by.as_ref().unwrap().as_str(),
            "ownership-borrowing"
        );
        assert_eq!(s.session_log, vec!["2026-01-20: tokio - runtime"]);
    }

    #[test]
    fn parses_the_original_state_md() {
        let content = include_str!("../state.md");
        let s = parse_markdown_state(content, Date::today()).unwrap();
        assert_eq!(s.concepts.len(), 18);
    }

    #[test]
    fn refuses_unknown_mastery() {
        let bad = SAMPLE.replace("exposed", "expert");
        assert!(parse_markdown_state(&bad, Date::today()).is_err());
    }

    #[test]
    fn run_writes_json_and_backups() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("state.md"), SAMPLE).unwrap();
        let out = run(dir.path()).unwrap();
        assert!(matches!(out, Outcome::Migrated { concepts: 2, .. }));
        let json = fs::read_to_string(dir.path().join("state.json")).unwrap();
        LearningState::from_json(&json).unwrap();
        let backups = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".backup."))
            .count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn run_without_state_md_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            run(dir.path()).unwrap(),
            Outcome::NothingToMigrate
        ));
    }
}

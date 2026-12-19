//! Spaced repetition rules.
//!
//! Pure functions: the caller passes in "today", so the results are easy to
//! test and do not depend on the clock.
//!
//! - Concepts: the next review is `2^times_reviewed` days away, capped at
//!   `max_interval_days`. Pass adds one review, partial keeps the interval,
//!   fail resets to zero and demotes `internalized` to `exposed`.
//! - Flashcards: the interval grows by ×2.5 (easy), ×2 (normal) or ×1.5
//!   (hard), rounded and capped.

use crate::model::{Concept, Date, Flashcard, FlashcardEase, LearningState, Mastery, ReviewResult};

#[derive(Debug, Clone, PartialEq)]
pub struct ConceptReview {
    pub last_reviewed: Date,
    pub times_reviewed: u32,
    pub review_due: Date,
    pub mastery: Mastery,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlashcardReview {
    pub last_reviewed: Date,
    pub interval: u32,
    pub ease: FlashcardEase,
    pub review_due: Date,
}

#[derive(Debug, Clone, Copy)]
pub struct SpacedRepetition {
    max_interval_days: u32,
}

impl SpacedRepetition {
    pub fn new(max_interval_days: u32) -> Self {
        Self {
            max_interval_days: max_interval_days.max(1),
        }
    }

    /// Days until the next concept review after `times_reviewed` reviews.
    pub fn concept_interval(&self, times_reviewed: u32) -> u32 {
        // 2^31 is already far past any sensible cap, so stop shifting there.
        let days = 1u64 << times_reviewed.min(31);
        days.min(u64::from(self.max_interval_days)) as u32
    }

    pub fn next_review(&self, today: Date, times_reviewed: u32) -> Date {
        today.add_days(i64::from(self.concept_interval(times_reviewed)))
    }

    pub fn flashcard_interval(&self, current: u32, ease: FlashcardEase) -> u32 {
        let grown = (f64::from(current) * ease.multiplier()).round() as u32;
        grown.clamp(1, self.max_interval_days)
    }

    pub fn is_due(&self, review_due: Option<Date>, today: Date) -> bool {
        review_due.is_some_and(|due| due <= today)
    }

    /// The first review of a newly seen concept: tomorrow.
    pub fn initial_review_date(&self, today: Date) -> Date {
        today.add_days(1)
    }

    /// Concepts that were started and are due, and flashcards that are due.
    /// Returns owned lists because callers filter and page them further.
    pub fn due_reviews(
        &self,
        state: &LearningState,
        today: Date,
    ) -> (Vec<Concept>, Vec<Flashcard>) {
        let concepts = state
            .concepts
            .iter()
            .filter(|c| c.mastery != Mastery::NotStarted && self.is_due(c.review_due, today))
            .cloned()
            .collect();
        let flashcards = state
            .flashcards
            .iter()
            .filter(|f| self.is_due(f.review_due, today))
            .cloned()
            .collect();
        (concepts, flashcards)
    }

    pub fn review_concept(
        &self,
        concept: &Concept,
        result: ReviewResult,
        today: Date,
    ) -> ConceptReview {
        let (times_reviewed, mastery) = match result {
            ReviewResult::Pass => (concept.times_reviewed.saturating_add(1), concept.mastery),
            ReviewResult::Partial => (concept.times_reviewed, concept.mastery),
            ReviewResult::Fail => {
                let mastery = match concept.mastery {
                    Mastery::Internalized => Mastery::Exposed,
                    other => other,
                };
                (0, mastery)
            }
        };
        ConceptReview {
            last_reviewed: today,
            times_reviewed,
            review_due: self.next_review(today, times_reviewed),
            mastery,
        }
    }

    pub fn review_flashcard(
        &self,
        card: &Flashcard,
        ease: FlashcardEase,
        today: Date,
    ) -> FlashcardReview {
        let interval = self.flashcard_interval(card.interval, ease);
        FlashcardReview {
            last_reviewed: today,
            interval,
            ease,
            review_due: today.add_days(i64::from(interval)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ConceptId, FlashcardId};

    fn sr() -> SpacedRepetition {
        SpacedRepetition::new(30)
    }

    fn day(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn concept(mastery: Mastery, times_reviewed: u32, review_due: Option<Date>) -> Concept {
        Concept {
            id: ConceptId::new("test-concept").unwrap(),
            name: "Test Concept".into(),
            mastery,
            blocked_by: None,
            first_seen: Some(day("2024-01-01")),
            last_reviewed: Some(day("2024-01-10")),
            times_reviewed,
            review_due,
            notes: String::new(),
        }
    }

    fn card(interval: u32, review_due: Option<Date>) -> Flashcard {
        Flashcard {
            id: FlashcardId::new("abc12345").unwrap(),
            question: "Q".into(),
            answer: "A".into(),
            source: "test".into(),
            last_reviewed: None,
            interval,
            ease: FlashcardEase::Normal,
            review_due,
        }
    }

    #[test]
    fn next_review_doubles_each_time() {
        let t = day("2024-01-10");
        assert_eq!(sr().next_review(t, 0), day("2024-01-11"));
        assert_eq!(sr().next_review(t, 1), day("2024-01-12"));
        assert_eq!(sr().next_review(t, 2), day("2024-01-14"));
    }

    #[test]
    fn next_review_caps_at_max() {
        let t = day("2024-01-10");
        assert_eq!(sr().next_review(t, 10), day("2024-02-09"));
        assert_eq!(sr().concept_interval(u32::MAX), 30);
    }

    #[test]
    fn flashcard_interval_by_ease() {
        assert_eq!(sr().flashcard_interval(4, FlashcardEase::Easy), 10);
        assert_eq!(sr().flashcard_interval(4, FlashcardEase::Normal), 8);
        assert_eq!(sr().flashcard_interval(4, FlashcardEase::Hard), 6);
    }

    #[test]
    fn flashcard_interval_rounds_half_up() {
        assert_eq!(sr().flashcard_interval(3, FlashcardEase::Hard), 5);
    }

    #[test]
    fn flashcard_interval_caps_at_max() {
        assert_eq!(sr().flashcard_interval(20, FlashcardEase::Easy), 30);
    }

    #[test]
    fn is_due_rules() {
        let t = day("2024-01-10");
        assert!(!sr().is_due(None, t));
        assert!(sr().is_due(Some(t), t));
        assert!(sr().is_due(Some(t.add_days(-5)), t));
        assert!(!sr().is_due(Some(t.add_days(5)), t));
    }

    #[test]
    fn pass_adds_a_review() {
        let t = day("2024-01-10");
        let r = sr().review_concept(
            &concept(Mastery::Exposed, 2, Some(t)),
            ReviewResult::Pass,
            t,
        );
        assert_eq!(r.times_reviewed, 3);
        assert_eq!(r.review_due, t.add_days(8));
        assert_eq!(r.mastery, Mastery::Exposed);
        assert_eq!(r.last_reviewed, t);
    }

    #[test]
    fn partial_keeps_the_interval() {
        let t = day("2024-01-10");
        let r = sr().review_concept(
            &concept(Mastery::Exposed, 2, Some(t)),
            ReviewResult::Partial,
            t,
        );
        assert_eq!(r.times_reviewed, 2);
        assert_eq!(r.review_due, t.add_days(4));
    }

    #[test]
    fn fail_resets_and_demotes_internalized() {
        let t = day("2024-01-10");
        let r = sr().review_concept(
            &concept(Mastery::Internalized, 5, Some(t)),
            ReviewResult::Fail,
            t,
        );
        assert_eq!(r.times_reviewed, 0);
        assert_eq!(r.review_due, t.add_days(1));
        assert_eq!(r.mastery, Mastery::Exposed);
    }

    #[test]
    fn fail_keeps_exposed() {
        let t = day("2024-01-10");
        let r = sr().review_concept(
            &concept(Mastery::Exposed, 3, Some(t)),
            ReviewResult::Fail,
            t,
        );
        assert_eq!(r.mastery, Mastery::Exposed);
    }

    #[test]
    fn flashcard_review_sets_interval_and_due_date() {
        let t = day("2024-01-10");
        let r = sr().review_flashcard(&card(4, Some(t)), FlashcardEase::Easy, t);
        assert_eq!(r.interval, 10);
        assert_eq!(r.review_due, day("2024-01-20"));
        assert_eq!(r.ease, FlashcardEase::Easy);
    }

    #[test]
    fn due_reviews_skip_not_started_concepts() {
        let t = day("2024-01-10");
        let mut state = LearningState::default_state(t);
        state.concepts = vec![
            concept(Mastery::Exposed, 1, Some(t)),
            concept(Mastery::NotStarted, 0, Some(t)),
            concept(Mastery::Exposed, 1, Some(t.add_days(3))),
        ];
        state.flashcards = vec![card(1, Some(t)), card(1, None)];
        let (concepts, flashcards) = sr().due_reviews(&state, t);
        assert_eq!(concepts.len(), 1);
        assert_eq!(flashcards.len(), 1);
    }
}

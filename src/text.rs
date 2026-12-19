//! Small text helpers: slugs and token budgets.

/// Make a URL- and file-name-safe slug.
///
/// Same rules as the TypeScript version: lowercase, keep ASCII letters, digits,
/// `_`, `-` and white space, turn runs of white space and `_` into one `-`,
/// and trim `-` from both ends.
pub fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.to_lowercase().chars() {
        let c = if c.is_whitespace() || c == '_' {
            '-'
        } else if c.is_ascii_alphanumeric() || c == '-' {
            c
        } else {
            continue;
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches('-').to_string()
}

/// Rough token estimate: one token is about four characters of English.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// The suffix added to text that [`truncate_to_token_budget`] shortened.
pub const TRUNCATION_SUFFIX: &str =
    "\n\n[Content truncated. Use pagination or request specific sections.]";

/// Shorten `text` so that it fits in `max_tokens`. Cuts on a character
/// boundary, so the result is always valid UTF-8.
pub fn truncate_to_token_budget(text: &str, max_tokens: usize) -> String {
    if estimate_tokens(text) <= max_tokens {
        return text.to_string();
    }
    let max_chars = (max_tokens * 4).saturating_sub(TRUNCATION_SUFFIX.chars().count());
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str(TRUNCATION_SUFFIX);
    out
}

/// Take at most `n` characters of `text`.
pub fn take_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_lowercases() {
        assert_eq!(slugify("HELLO"), "hello");
    }

    #[test]
    fn slugify_replaces_spaces() {
        assert_eq!(slugify("hello world"), "hello-world");
    }

    #[test]
    fn slugify_removes_special_characters() {
        assert_eq!(slugify("hello@world!"), "helloworld");
    }

    #[test]
    fn slugify_collapses_spaces_and_underscores() {
        assert_eq!(slugify("hello   world"), "hello-world");
        assert_eq!(slugify("hello_world"), "hello-world");
        assert_eq!(slugify("a _ - b"), "a-b");
    }

    #[test]
    fn slugify_trims_hyphens() {
        assert_eq!(slugify("-hello-"), "hello");
        assert_eq!(slugify("  hello  "), "hello");
    }

    #[test]
    fn slugify_concept_names() {
        assert_eq!(slugify("Ownership & Borrowing"), "ownership-borrowing");
        assert_eq!(
            slugify("Error Handling (Result, ?, thiserror, anyhow)"),
            "error-handling-result-thiserror-anyhow"
        );
        assert_eq!(slugify("Async/Await & Futures"), "asyncawait-futures");
    }

    #[test]
    fn estimate_tokens_is_chars_div_4_rounded_up() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("test"), 1);
        assert_eq!(estimate_tokens("hello"), 2);
        assert_eq!(estimate_tokens(&"a".repeat(100)), 25);
    }

    #[test]
    fn truncate_keeps_short_text() {
        assert_eq!(truncate_to_token_budget("short", 100), "short");
    }

    #[test]
    fn truncate_shortens_long_text() {
        let text = "a".repeat(1000);
        let out = truncate_to_token_budget(&text, 50);
        assert!(out.chars().count() <= 200);
        assert!(out.ends_with(TRUNCATION_SUFFIX));
    }

    #[test]
    fn truncate_is_utf8_safe() {
        let text = "🦀".repeat(1000);
        let out = truncate_to_token_budget(&text, 50);
        assert!(out.starts_with('🦀'));
    }
}

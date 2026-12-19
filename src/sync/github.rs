//! GitHub repositories: the markdown files at the repository root.

use std::path::Path;

use anyhow::Result;
use serde::Deserialize;

use super::{Chapter, Http, chapter_filename};

#[derive(Deserialize)]
struct Entry {
    name: String,
    download_url: Option<String>,
}

pub fn sync(http: &Http, dir: &Path, name: &str, repo: &str) -> Result<Vec<Chapter>> {
    let api_url = format!("https://api.github.com/repos/{repo}/contents");
    let entries: Vec<Entry> = match http
        .text(&api_url)
        .and_then(|t| Ok(serde_json::from_str(&t)?))
    {
        Ok(e) => e,
        Err(e) => {
            println!("  ⚠️  GitHub API failed ({e:#}); falling back to README.md");
            return readme_fallback(http, dir, name, repo);
        }
    };

    let mut chapters = Vec::new();
    let markdown = entries.into_iter().filter(|e| e.name.ends_with(".md"));
    for (i, entry) in markdown.enumerate() {
        let number = i + 1;
        let Some(download_url) = entry.download_url else {
            continue;
        };
        let content = match http.text(&download_url) {
            Ok(c) => c,
            Err(e) => {
                println!("  ✗ {e:#}");
                continue;
            }
        };
        let title = first_heading(&content).unwrap_or_else(|| title_from_filename(&entry.name));
        let filename = chapter_filename(number, &title);
        let source = format!("https://github.com/{repo}/blob/main/{}", entry.name);
        std::fs::write(
            dir.join(&filename),
            with_source_line(&content, &title, &source),
        )?;
        println!("  ✓ {filename}");
        chapters.push(Chapter {
            number,
            title,
            filename,
            source_url: download_url,
        });
    }
    Ok(chapters)
}

fn readme_fallback(http: &Http, dir: &Path, name: &str, repo: &str) -> Result<Vec<Chapter>> {
    let url = format!("https://raw.githubusercontent.com/{repo}/main/README.md");
    let text = http.text(&url)?;
    let filename = "01-readme.md".to_string();
    std::fs::write(
        dir.join(&filename),
        format!("# {name}\n\n> Source: https://github.com/{repo}\n\n{text}"),
    )?;
    println!("  ✓ {filename}");
    Ok(vec![Chapter {
        number: 1,
        title: "README".into(),
        filename,
        source_url: url,
    }])
}

/// The text of the first `# Heading` line.
fn first_heading(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let rest = line.strip_prefix('#')?;
        let first = rest.chars().next()?;
        first
            .is_whitespace()
            .then(|| rest.trim().to_string())
            .filter(|t| !t.is_empty())
    })
}

/// `getting-started.md` → `Getting Started`.
fn title_from_filename(filename: &str) -> String {
    filename
        .trim_end_matches(".md")
        .replace('-', " ")
        .split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f
                    .to_uppercase()
                    .chain(c.flat_map(char::to_lowercase))
                    .collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Make sure the file starts with a title, then put a source line under it.
fn with_source_line(content: &str, title: &str, source: &str) -> String {
    let content = if content.starts_with("# ") {
        content.to_string()
    } else {
        format!("# {title}\n\n{content}")
    };
    let source_line = format!("\n> Source: {source}\n\n");
    match content.split_once('\n') {
        Some((first, rest)) => format!("{first}{source_line}{rest}"),
        None => format!("{content}{source_line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_first_level_one_heading() {
        assert_eq!(
            first_heading("intro\n## Sub\n# Main Title\n"),
            Some("Main Title".into())
        );
        assert_eq!(first_heading("no heading"), None);
    }

    #[test]
    fn titles_from_filenames() {
        assert_eq!(title_from_filename("getting-started.md"), "Getting Started");
        assert_eq!(title_from_filename("FAQ.md"), "Faq");
    }

    #[test]
    fn adds_source_line_under_title() {
        let out = with_source_line("# Title\nBody", "Title", "https://x");
        assert_eq!(out, "# Title\n> Source: https://x\n\nBody");
        let out = with_source_line("Body", "T", "https://x");
        assert!(out.starts_with("# T\n> Source: https://x\n\n\nBody"));
    }
}

//! `rust-learning sync`: download reference books and convert them to markdown.
//!
//! Output: `references/{source}/{nn}-{chapter-slug}.md`, a `_meta.json` per
//! source, and `references/INDEX.md`. Same layout as the Python script, so the
//! MCP server can serve the files as resources.

mod github;
mod mdbook;
#[cfg(feature = "pdf")]
mod pdf;

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::text::slugify;

/// What kind of source a reference is, and where to fetch it.
#[derive(Debug, Clone, Copy)]
pub enum SourceKind {
    /// An mdBook site; chapters are found from its table of contents.
    MdBook { url: &'static str },
    /// Markdown files at the root of a GitHub repository.
    GitHub { repo: &'static str },
    /// A PDF; chapters come from its outline (bookmarks). With `url: None`,
    /// put your own copy at `references/{name}/_source.pdf`.
    Pdf { url: Option<&'static str> },
}

impl SourceKind {
    pub fn label(&self) -> &'static str {
        match self {
            SourceKind::MdBook { .. } => "mdbook",
            SourceKind::GitHub { .. } => "github",
            SourceKind::Pdf { .. } => "pdf",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub name: &'static str,
    pub description: &'static str,
    pub kind: SourceKind,
}

/// The reference sources. Add new ones here.
pub const SOURCES: &[Source] = &[
    Source {
        name: "effective-rust",
        description: "Idiomatic Rust patterns and common pitfalls",
        kind: SourceKind::MdBook {
            url: "https://www.lurklurk.org/effective-rust/",
        },
    },
    Source {
        name: "rust-design-patterns",
        description: "Rust idioms, design patterns, and anti-patterns",
        kind: SourceKind::MdBook {
            url: "https://rust-unofficial.github.io/patterns/",
        },
    },
    Source {
        name: "rust-api-guidelines",
        description: "Rust library design conventions",
        kind: SourceKind::MdBook {
            url: "https://rust-lang.github.io/api-guidelines/",
        },
    },
    Source {
        name: "rust-atomics-and-locks",
        description: "Concurrency and memory ordering in Rust",
        kind: SourceKind::MdBook {
            url: "https://marabos.nl/atomics/",
        },
    },
    Source {
        name: "async-book",
        description: "Asynchronous programming in Rust",
        kind: SourceKind::MdBook {
            url: "https://rust-lang.github.io/async-book/",
        },
    },
    Source {
        name: "rustonomicon",
        description: "The Dark Arts of Unsafe Rust",
        kind: SourceKind::MdBook {
            url: "https://doc.rust-lang.org/nomicon/",
        },
    },
    Source {
        name: "rust-macros",
        description: "The Little Book of Rust Macros",
        kind: SourceKind::MdBook {
            url: "https://veykril.github.io/tlborm/",
        },
    },
    Source {
        name: "apollo-rust-best-practices",
        description: "Apollo's Rust best practices and standards",
        kind: SourceKind::GitHub {
            repo: "apollographql/rust-best-practices",
        },
    },
    Source {
        name: "rust-in-action",
        description: "Systems concepts and practical Rust projects",
        kind: SourceKind::Pdf { url: None },
    },
    Source {
        name: "rust-for-rustaceans",
        description: "Deep dives and advanced traits",
        kind: SourceKind::Pdf { url: None },
    },
    Source {
        name: "black-hat-rust",
        description: "Security and offensive tooling in Rust",
        kind: SourceKind::Pdf { url: None },
    },
];

/// One written chapter.
#[derive(Debug, Clone, Serialize)]
pub struct Chapter {
    pub number: usize,
    pub title: String,
    pub filename: String,
    pub source_url: String,
}

/// Longest slug in a chapter file name.
const MAX_SLUG: usize = 50;

/// `{nn}-{slug}.md`. A long slug is cut at a word boundary.
pub fn chapter_filename(number: usize, title: &str) -> String {
    let slug = slugify(title);
    let slug = if slug.len() <= MAX_SLUG {
        slug.as_str()
    } else {
        // The slug is ASCII, so byte positions are character positions.
        let cut = &slug[..=MAX_SLUG];
        match cut.rfind('-') {
            Some(i) if i > 0 => &slug[..i],
            _ => &slug[..MAX_SLUG],
        }
    };
    let slug = if slug.is_empty() { "chapter" } else { slug };
    format!("{number:02}-{slug}.md")
}

/// Tidy a chapter title: one space between words, and no leading section
/// number such as `1.1.` (mdBook puts it in the link text; the file number
/// already gives the order).
pub fn clean_title(raw: &str) -> String {
    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = title.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let prefix = &title[..title.len() - rest.len()];
    // `1.`, `1.1.` or `3.10`, followed by a space; a bare year is not one.
    let looks_numbered = prefix.contains('.')
        && rest.starts_with(' ')
        && prefix.starts_with(|c: char| c.is_ascii_digit());
    let rest = rest.trim_start();
    if looks_numbered && !rest.is_empty() {
        rest.to_string()
    } else {
        title
    }
}

/// A blocking HTTP client that honours `HTTPS_PROXY` and the system trust store.
pub struct Http {
    agent: ureq::Agent,
}

impl Http {
    const MAX_BODY: u64 = 256 * 1024 * 1024;

    pub fn new() -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .user_agent(concat!("rust-learning-sync/", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(Duration::from_secs(120)))
            .tls_config(tls)
            .build()
            .new_agent();
        Self { agent }
    }

    fn get(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let mut req = self.agent.get(url);
        if url.starts_with("https://api.github.com/") {
            req = req.header("Accept", "application/vnd.github+json");
            if let Ok(token) = std::env::var("GITHUB_TOKEN") {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
        }
        req.call().with_context(|| format!("GET {url}"))
    }

    /// The body as text. Bytes that are not valid UTF-8 become U+FFFD, like
    /// a browser would show them, instead of failing the whole page.
    pub fn text(&self, url: &str) -> Result<String> {
        Ok(self.page(url)?.1)
    }

    /// The `Content-Type` (lowercase, may be empty) and the body as text.
    pub fn page(&self, url: &str) -> Result<(String, String)> {
        let mut response = self.get(url)?;
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(Self::MAX_BODY)
            .read_to_vec()
            .with_context(|| format!("read {url}"))?;
        Ok((content_type, String::from_utf8_lossy(&bytes).into_owned()))
    }

    pub fn bytes(&self, url: &str) -> Result<Vec<u8>> {
        self.get(url)?
            .body_mut()
            .with_config()
            .limit(Self::MAX_BODY)
            .read_to_vec()
            .with_context(|| format!("read {url}"))
    }
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Serialize)]
struct Meta<'a> {
    source: &'a str,
    #[serde(flatten)]
    location: Location<'a>,
    description: &'a str,
    chapters: &'a [Chapter],
}

#[derive(Serialize)]
#[serde(untagged)]
enum Location<'a> {
    MdBook { base_url: &'a str },
    GitHub { repo: &'a str },
    Pdf { source_url: Option<&'a str> },
}

fn write_meta(dir: &Path, source: &Source, chapters: &[Chapter]) -> Result<()> {
    let location = match source.kind {
        SourceKind::MdBook { url } => Location::MdBook { base_url: url },
        SourceKind::GitHub { repo } => Location::GitHub { repo },
        SourceKind::Pdf { url } => Location::Pdf { source_url: url },
    };
    let meta = Meta {
        source: source.name,
        location,
        description: source.description,
        chapters,
    };
    std::fs::write(dir.join("_meta.json"), serde_json::to_string_pretty(&meta)?)?;
    Ok(())
}

fn sync_source(http: &Http, references_dir: &Path, source: &Source) -> Result<Vec<Chapter>> {
    let dir = references_dir.join(source.name);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let chapters = match source.kind {
        SourceKind::MdBook { url } => mdbook::sync(http, &dir, url)?,
        SourceKind::GitHub { repo } => github::sync(http, &dir, source.name, repo)?,
        #[cfg(feature = "pdf")]
        SourceKind::Pdf { url } => pdf::sync(http, &dir, source.name, url)?,
        #[cfg(not(feature = "pdf"))]
        SourceKind::Pdf { .. } => {
            println!("  ⚠️  Skipped: built without the `pdf` feature");
            return Ok(Vec::new());
        }
    };
    if !chapters.is_empty() {
        remove_stale_chapters(&dir, &chapters)?;
    }
    write_meta(&dir, source, &chapters)?;
    Ok(chapters)
}

/// Delete chapter files from an earlier sync that this sync did not write,
/// for example after a change in file names. Only runs after a sync that
/// wrote chapters, so a failed download never deletes anything.
fn remove_stale_chapters(dir: &Path, chapters: &[Chapter]) -> Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_chapter =
            name.ends_with(".md") && name.as_bytes().first().is_some_and(u8::is_ascii_digit);
        if is_chapter && !chapters.iter().any(|c| c.filename == name) {
            std::fs::remove_file(entry.path())?;
            println!("  - removed old {name}");
        }
    }
    Ok(())
}

fn write_index(references_dir: &Path, results: &[(&Source, Vec<Chapter>)]) -> Result<()> {
    let mut sorted: Vec<_> = results.iter().collect();
    sorted.sort_by_key(|(s, _)| s.name);
    let mut out = format!(
        "# Rust Learning References\n\nMaster index of all synced reference materials.\n\nLast updated: {}\n\n",
        jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S")
    );
    for (source, chapters) in sorted {
        out.push_str(&format!(
            "## {}\n\n*{}*\n\n",
            source.name, source.description
        ));
        if chapters.is_empty() {
            out.push_str("*No chapters synced*\n\n");
        } else {
            for c in chapters {
                out.push_str(&format!(
                    "- [{}]({}/{})\n",
                    c.title, source.name, c.filename
                ));
            }
            out.push('\n');
        }
        out.push_str("---\n\n");
    }
    let path = references_dir.join("INDEX.md");
    std::fs::write(&path, out)?;
    println!("✓ Generated {}", path.display());
    Ok(())
}

/// Sync `only` (source names), or every source when `only` is empty.
pub fn run(references_dir: &Path, only: &[String]) -> Result<()> {
    if let Some(unknown) = only
        .iter()
        .find(|n| !SOURCES.iter().any(|s| s.name == n.as_str()))
    {
        bail!("Unknown source {unknown:?}. Run `rust-learning sync --list` to see the sources.");
    }
    println!("🦀 Rust Learning Reference Sync\n{}", "=".repeat(40));
    std::fs::create_dir_all(references_dir)?;

    let http = Http::new();
    let mut results = Vec::new();
    for source in SOURCES
        .iter()
        .filter(|s| only.is_empty() || only.iter().any(|n| n == s.name))
    {
        println!("\n📚 Syncing {} ({})...", source.name, source.kind.label());
        let chapters = sync_source(&http, references_dir, source).unwrap_or_else(|e| {
            println!("  ✗ Failed: {e:#}");
            Vec::new()
        });
        results.push((source, chapters));
        if matches!(source.kind, SourceKind::MdBook { .. }) {
            std::thread::sleep(Duration::from_secs(1)); // be nice to servers
        }
    }

    // Keep sources that were not synced this time in the index.
    let mut all = results;
    for source in SOURCES {
        if !all.iter().any(|(s, _)| s.name == source.name) {
            all.push((source, read_existing_chapters(references_dir, source.name)));
        }
    }
    println!("\n📝 Generating INDEX.md...");
    write_index(references_dir, &all)?;

    let total: usize = all.iter().map(|(_, c)| c.len()).sum();
    println!(
        "\n{}\n✅ Sync complete!\n   Sources: {}\n   Chapters: {total}",
        "=".repeat(40),
        all.len()
    );
    Ok(())
}

fn read_existing_chapters(references_dir: &Path, name: &str) -> Vec<Chapter> {
    #[derive(serde::Deserialize)]
    struct ExistingMeta {
        chapters: Vec<ExistingChapter>,
    }
    #[derive(serde::Deserialize)]
    struct ExistingChapter {
        number: usize,
        title: String,
        filename: String,
        source_url: String,
    }
    std::fs::read_to_string(references_dir.join(name).join("_meta.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<ExistingMeta>(&s).ok())
        .map(|m| {
            m.chapters
                .into_iter()
                .map(|c| Chapter {
                    number: c.number,
                    title: c.title,
                    filename: c.filename,
                    source_url: c.source_url,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_filenames() {
        assert_eq!(chapter_filename(1, "Preface"), "01-preface.md");
        assert_eq!(
            chapter_filename(12, "Item 3: Prefer Option & Result"),
            "12-item-3-prefer-option-result.md"
        );
        assert_eq!(chapter_filename(3, "???"), "03-chapter.md");
        let long = chapter_filename(4, &"word ".repeat(30));
        assert!(long.len() <= "04-".len() + MAX_SLUG + ".md".len());
        assert!(!long.contains("-.md"));
    }

    #[test]
    fn long_names_are_cut_between_words() {
        assert_eq!(
            chapter_filename(5, "Item 2: Use the type system to express common behaviour"),
            "05-item-2-use-the-type-system-to-express-common.md"
        );
        assert_eq!(
            chapter_filename(
                6,
                "Item 3: Prefer Option and Result transforms over explicit match expressions"
            ),
            "06-item-3-prefer-option-and-result-transforms-over.md"
        );
        assert_eq!(
            chapter_filename(7, &"x".repeat(80)),
            format!("07-{}.md", "x".repeat(50))
        );
    }

    #[test]
    fn titles_lose_section_numbers() {
        assert_eq!(
            clean_title("1.1. Item 1: Use the type system"),
            "Item 1: Use the type system"
        );
        assert_eq!(clean_title("1.\n   Types"), "Types");
        assert_eq!(clean_title("3.10 Lifetimes"), "Lifetimes");
        assert_eq!(clean_title("Preface"), "Preface");
        assert_eq!(clean_title("2024 in review"), "2024 in review");
        assert_eq!(clean_title("2.5"), "2.5");
        assert_eq!(clean_title("1st steps"), "1st steps");
    }

    #[test]
    fn stale_chapters_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["01-preface.md", "03-1types.md", "_source.pdf", "notes.md"] {
            std::fs::write(dir.path().join(f), "x").unwrap();
        }
        let kept = Chapter {
            number: 1,
            title: "Preface".into(),
            filename: "01-preface.md".into(),
            source_url: String::new(),
        };
        remove_stale_chapters(dir.path(), &[kept]).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["01-preface.md", "_source.pdf", "notes.md"]);
    }

    #[test]
    fn source_names_are_unique() {
        let mut names: Vec<_> = SOURCES.iter().map(|s| s.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), SOURCES.len());
    }

    #[test]
    fn meta_json_layout_matches_python_script() {
        let dir = tempfile::tempdir().unwrap();
        let chapters = vec![Chapter {
            number: 1,
            title: "Preface".into(),
            filename: "01-preface.md".into(),
            source_url: "https://example.com/".into(),
        }];
        write_meta(dir.path(), &SOURCES[0], &chapters).unwrap();
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("_meta.json")).unwrap())
                .unwrap();
        assert_eq!(meta["source"], "effective-rust");
        assert_eq!(meta["base_url"], "https://www.lurklurk.org/effective-rust/");
        assert_eq!(meta["chapters"][0]["source_url"], "https://example.com/");
        assert_eq!(
            read_existing_chapters(
                dir.path().parent().unwrap(),
                dir.path().file_name().unwrap().to_str().unwrap()
            )
            .len(),
            1
        );
    }
}

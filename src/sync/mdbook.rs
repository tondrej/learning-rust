//! mdBook sites: find the chapters from the table of contents, then convert
//! each page's main content from HTML to markdown.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use scraper::{Html, Selector};
use url::Url;

use super::{Chapter, Http, chapter_filename, clean_title};

/// Elements that are never chapter content.
const NOISE: &[&str] = &[
    "nav",
    "header",
    "footer",
    "aside",
    ".sidebar",
    ".nav",
    ".navigation",
    ".menu",
    ".header",
    ".footer",
    ".toc",
    "script",
    "style",
    "noscript",
    ".buttons",
    ".nav-chapters",
    ".nav-wrapper",
    "#sidebar",
    "#menu-bar",
];

/// Where the main content usually is, in order of preference.
const MAIN: &[&str] = &[
    "main", "article", ".content", "#content", ".main", ".chapter",
];

pub fn sync(http: &Http, dir: &Path, base_url: &str) -> Result<Vec<Chapter>> {
    let base = Url::parse(base_url)?;

    // The table of contents is on any page; try the usual ones.
    let toc = ["SUMMARY.html", "print.html", ""]
        .iter()
        .filter_map(|page| base.join(page).ok())
        .find_map(|url| http.text(url.as_str()).ok());
    let Some(toc) = toc else {
        bail!("could not fetch the table of contents");
    };

    let mut chapters = Vec::new();
    for (i, (title, url)) in chapter_links(&toc, &base).into_iter().enumerate() {
        let number = i + 1;
        let html = match http.page(url.as_str()) {
            Ok((content_type, body)) if is_html(&content_type) => body,
            Ok((content_type, _)) => {
                println!("  - skipped {url} (not a page: {content_type})");
                continue;
            }
            Err(e) => {
                println!("  ✗ {e:#}");
                continue;
            }
        };
        let content = html_to_markdown(&html);
        if content.chars().count() < 100 {
            continue; // empty or stub page
        }
        let filename = chapter_filename(number, &title);
        std::fs::write(
            dir.join(&filename),
            format!("# {title}\n\n> Source: {url}\n\n{content}"),
        )?;
        println!("  ✓ {filename}");
        chapters.push(Chapter {
            number,
            title,
            filename,
            source_url: url.to_string(),
        });
    }
    Ok(chapters)
}

/// Same-site links with text, without fragments or duplicates, in page order.
pub fn chapter_links(html: &str, base: &Url) -> Vec<(String, Url)> {
    let doc = Html::parse_document(html);
    let anchors = Selector::parse("a[href]").expect("valid selector");
    let base_trimmed = base.as_str().trim_end_matches('/');
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for a in doc.select(&anchors) {
        let href = a.value().attr("href").unwrap_or_default();
        // Keep the spaces between text pieces: mdBook writes
        // `<strong>1.1.</strong> Item 1`, and trimming each piece glued them.
        let text = clean_title(&a.text().collect::<String>());
        if text.is_empty()
            || href.is_empty()
            || href.starts_with('#')
            || href.starts_with("javascript:")
        {
            continue;
        }
        let lower = href.to_lowercase();
        if lower.contains("print.html") || lower.contains("summary.html") {
            continue;
        }
        let Ok(mut url) = base.join(href) else {
            continue;
        };
        if url.host_str() != base.host_str()
            || url.port_or_known_default() != base.port_or_known_default()
        {
            continue;
        }
        url.set_fragment(None);
        let key = url.as_str().to_string();
        if key.trim_end_matches('/') == base_trimmed || !seen.insert(key) {
            continue;
        }
        out.push((text, url));
    }
    out
}

/// Chapters are HTML pages; links to files (zip, pdf, images) are not.
/// A missing `Content-Type` counts as HTML.
fn is_html(content_type: &str) -> bool {
    content_type.is_empty() || content_type.contains("text/html") || content_type.contains("xhtml")
}

/// Remove navigation and other noise, keep the main content, convert it.
pub fn html_to_markdown(html: &str) -> String {
    let mut doc = Html::parse_document(html);

    let noise: Vec<_> = NOISE
        .iter()
        .filter_map(|s| Selector::parse(s).ok())
        .flat_map(|sel| doc.select(&sel).map(|e| e.id()).collect::<Vec<_>>())
        .collect();
    for id in noise {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }

    let main_html = MAIN
        .iter()
        .filter_map(|s| Selector::parse(s).ok())
        .find_map(|sel| doc.select(&sel).next().map(|e| e.html()))
        .or_else(|| {
            let body = Selector::parse("body").expect("valid selector");
            doc.select(&body).next().map(|e| e.html())
        })
        .unwrap_or_else(|| doc.html());

    let converter = htmd::HtmlToMarkdown::builder()
        .options(htmd::options::Options {
            heading_style: htmd::options::HeadingStyle::Atx,
            bullet_list_marker: htmd::options::BulletListMarker::Dash,
            ul_bullet_spacing: 1,
            ol_number_spacing: 1,
            ..Default::default()
        })
        .skip_tags(vec!["script", "style", "noscript"])
        .build();
    let markdown = converter.convert(main_html.as_str()).unwrap_or_default();
    collapse_blank_lines(&markdown).trim().to_string()
}

/// Turn three or more newlines into two.
fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut newlines = 0;
    for c in text.chars() {
        if c == '\n' {
            newlines += 1;
            if newlines > 2 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<html><body>
        <nav id="sidebar"><a href="intro.html">Introduction</a><a href="ch1.html#x"><strong aria-hidden="true">1.1.</strong> Chapter 1</a></nav>
        <div id="menu-bar"><a href="print.html">Print</a></div>
        <main>
          <h1>Chapter One</h1>
          <p>Ownership is <strong>the</strong> core idea.</p>
          <ul><li>Moves</li><li>Borrows</li></ul>
          <pre><code class="language-rust">let s = String::new();</code></pre>
          <script>alert(1)</script>
        </main>
        <a href="ch1.html">Chapter 1 again</a>
        <a href="https://other.example/x.html">Elsewhere</a>
        <a href="#top">Top</a>
        <a href="../">Up</a>
    </body></html>"##;

    #[test]
    fn finds_same_site_chapter_links() {
        let base = Url::parse("https://books.example/book/").unwrap();
        let links = chapter_links(PAGE, &base);
        let urls: Vec<_> = links
            .iter()
            .map(|(t, u)| (t.as_str(), u.as_str()))
            .collect();
        assert_eq!(
            urls,
            [
                ("Introduction", "https://books.example/book/intro.html"),
                ("Chapter 1", "https://books.example/book/ch1.html"),
                ("Up", "https://books.example/"),
            ]
        );
    }

    #[test]
    fn converts_main_content_only() {
        let md = html_to_markdown(PAGE);
        assert!(md.starts_with("# Chapter One"), "{md}");
        assert!(md.contains("Ownership is **the** core idea."));
        assert!(md.contains("- Moves"));
        assert!(md.contains("let s = String::new();"));
        assert!(!md.contains("alert"));
        assert!(!md.contains("Introduction"));
    }

    #[test]
    fn only_html_pages_are_chapters() {
        assert!(is_html("text/html; charset=utf-8"));
        assert!(is_html(""));
        assert!(is_html("application/xhtml+xml"));
        assert!(!is_html("application/zip"));
        assert!(!is_html("image/png"));
    }

    #[test]
    fn collapses_blank_lines() {
        assert_eq!(collapse_blank_lines("a\n\n\n\nb\n\nc"), "a\n\nb\n\nc");
    }
}

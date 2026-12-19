//! PDFs: download once, then split into chapters by the top-level outline.

use std::path::Path;

use anyhow::{Context, Result};

use super::{Chapter, Http, chapter_filename};

pub fn sync(http: &Http, dir: &Path, name: &str, url: Option<&str>) -> Result<Vec<Chapter>> {
    let pdf_path = dir.join("_source.pdf");
    if pdf_path.exists() {
        println!("  ℹ️  Using {}", pdf_path.display());
    } else if let Some(url) = url {
        println!("  ⬇️  Downloading PDF...");
        let bytes = http.bytes(url)?;
        std::fs::write(&pdf_path, bytes)?;
        println!("  ✓ Downloaded {}", pdf_path.display());
    } else {
        println!(
            "  ⚠️  Skipped: put your copy of the book at {}",
            pdf_path.display()
        );
        return Ok(Vec::new());
    }
    let pdf_path_display = pdf_path.display().to_string();
    let url = url.unwrap_or(&pdf_path_display);

    let pages = pdf_extract::extract_text_by_pages(&pdf_path)
        .with_context(|| format!("extract text from {}", pdf_path.display()))?;
    let outline = lopdf::Document::load(&pdf_path)
        .ok()
        .and_then(|doc| doc.get_toc().ok())
        .map(|toc| {
            toc.toc
                .into_iter()
                .map(|t| (t.level, t.title, t.page))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut chapters = Vec::new();
    if outline.is_empty() {
        println!("  ℹ️  No outline found, extracting as one document");
        let filename = "01-full-content.md".to_string();
        let title = name
            .split('-')
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(" ");
        std::fs::write(
            dir.join(&filename),
            format!(
                "# {title}\n\n> Source: {url}\n\n{}\n",
                pages.concat().trim()
            ),
        )?;
        println!("  ✓ {filename}");
        chapters.push(Chapter {
            number: 1,
            title: "Full Content".into(),
            filename,
            source_url: url.into(),
        });
        return Ok(chapters);
    }

    for (title, start, end) in top_level_ranges(&outline, pages.len()) {
        let text: String = pages[start - 1..end].concat();
        if text.trim().is_empty() {
            continue;
        }
        let number = chapters.len() + 1;
        let filename = chapter_filename(number, &title);
        std::fs::write(
            dir.join(&filename),
            format!(
                "# {title}\n\n> Source: {url} (Page {start})\n\n{}\n",
                text.trim()
            ),
        )?;
        println!("  ✓ {filename}");
        chapters.push(Chapter {
            number,
            title,
            filename,
            source_url: format!("{url}#page={start}"),
        });
    }
    Ok(chapters)
}

/// For each top-level outline entry: its title and its 1-based page range
/// (inclusive), ending where the next entry of the same or a higher level starts.
pub fn top_level_ranges(
    outline: &[(usize, String, usize)],
    page_count: usize,
) -> Vec<(String, usize, usize)> {
    let min_level = outline.iter().map(|(l, _, _)| *l).min().unwrap_or(1);
    let mut out = Vec::new();
    for (i, (level, title, page)) in outline.iter().enumerate() {
        if *level != min_level || *page == 0 || *page > page_count {
            continue;
        }
        let end = outline[i + 1..]
            .iter()
            .find(|(l, _, _)| *l <= *level)
            .map(|(_, _, p)| *p)
            .unwrap_or(page_count + 1);
        // The next chapter's first page belongs to the next chapter
        // (the Python script included it in both; this does not).
        let end = end.saturating_sub(1).clamp(*page, page_count);
        out.push((title.clone(), *page, end));
    }
    out
}

fn capitalize(word: &str) -> String {
    let mut c = word.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_follow_top_level_entries() {
        let outline = vec![
            (1, "Preface".to_string(), 1),
            (1, "Ownership".to_string(), 3),
            (2, "Moves".to_string(), 4),
            (1, "Traits".to_string(), 10),
        ];
        assert_eq!(
            top_level_ranges(&outline, 12),
            vec![
                ("Preface".to_string(), 1, 2),
                ("Ownership".to_string(), 3, 9),
                ("Traits".to_string(), 10, 12),
            ]
        );
    }

    #[test]
    fn skips_entries_outside_the_document() {
        let outline = vec![(1, "A".to_string(), 1), (1, "B".to_string(), 99)];
        assert_eq!(top_level_ranges(&outline, 5), vec![("A".to_string(), 1, 5)]);
    }
}

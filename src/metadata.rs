use std::collections::BTreeSet;

use anyhow::Context;
use djvu_rs::DjVuDocument;

use crate::scan::{BookFormat, SourceBook};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub file_as: Option<String>,
    /// MARC relator codes, e.g. ["aut"].
    pub roles: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Book {
    pub source: SourceBook,
    pub title: Option<String>,
    /// Eligible authors only; empty means "Unknown Author".
    pub authors: Vec<Author>,
    /// dc:subject / dc:tags, retained for future genre grouping.
    pub subjects: Vec<String>,
}

/// Read metadata from a supported book. `Ok(None)` means the file carries no
/// usable metadata and should be skipped rather than linked under an invented
/// author.
pub fn read_book(source: &SourceBook) -> anyhow::Result<Option<Book>> {
    match source.format() {
        Some(BookFormat::Epub) => read_epub(source).map(Some),
        Some(BookFormat::Pdf) => read_pdf(source),
        Some(BookFormat::Djvu) => read_djvu(source),
        None => Ok(None),
    }
}

/// Read metadata from an EPUB. Author role filtering happens here.
fn read_epub(source: &SourceBook) -> anyhow::Result<Book> {
    let epub = rbook::Epub::options()
        .skip_toc(true)
        .open(&source.path)
        .with_context(|| format!("read EPUB metadata {}", source.path.display()))?;
    let metadata = epub.metadata();

    let title = metadata.title().map(|title| title.value().to_string());
    let subjects = metadata
        .tags()
        .map(|tag| tag.value().to_string())
        .collect::<Vec<_>>();

    let mut authors = Vec::new();
    collect_eligible_authors(metadata.creators(), true, &mut authors);

    if authors.is_empty() {
        collect_eligible_authors(metadata.contributors(), false, &mut authors);
    }

    Ok(Book {
        source: source.clone(),
        title,
        authors,
        subjects,
    })
}

fn read_pdf(source: &SourceBook) -> anyhow::Result<Option<Book>> {
    let metadata = lopdf::Document::load_metadata(&source.path)
        .with_context(|| format!("read PDF metadata {}", source.path.display()))?;

    let title = clean_optional(metadata.title).filter(|value| !is_placeholder_title(value));
    let authors = authors_from_metadata(metadata.author);
    let mut subjects = Vec::new();
    if let Some(subject) = metadata.subject {
        subjects.extend(split_subjects(&subject));
    }
    if let Some(keywords) = metadata.keywords {
        subjects.extend(split_subjects(&keywords));
    }
    dedupe_subjects(&mut subjects);

    if title.is_none() && authors.is_empty() {
        return Ok(None);
    }

    Ok(Some(Book {
        source: source.clone(),
        title,
        authors,
        subjects,
    }))
}

fn read_djvu(source: &SourceBook) -> anyhow::Result<Option<Book>> {
    let data = std::fs::read(&source.path)
        .with_context(|| format!("read DJVU metadata {}", source.path.display()))?;
    let document = DjVuDocument::parse(&data)
        .with_context(|| format!("parse DJVU {}", source.path.display()))?;
    let Some(metadata) = document
        .metadata()
        .with_context(|| format!("read DJVU metadata {}", source.path.display()))?
    else {
        return Ok(None);
    };

    let title = clean_optional(metadata.title).filter(|value| !is_placeholder_title(value));
    let authors = authors_from_metadata(metadata.author);
    let mut subjects = Vec::new();
    if let Some(subject) = metadata.subject {
        subjects.extend(split_subjects(&subject));
    }
    if let Some(keywords) = metadata.keywords {
        subjects.extend(split_subjects(&keywords));
    }
    dedupe_subjects(&mut subjects);

    if title.is_none() && authors.is_empty() {
        return Ok(None);
    }

    Ok(Some(Book {
        source: source.clone(),
        title,
        authors,
        subjects,
    }))
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn is_placeholder_title(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "untitled" | "unknown" | "unknown title" | "no title" | "n/a" | "na" | "none" | "-"
    )
}

fn authors_from_metadata(value: Option<String>) -> Vec<Author> {
    let Some(value) = clean_optional(value) else {
        return Vec::new();
    };

    let mut seen = BTreeSet::new();
    let mut authors = Vec::new();
    for name in split_author_string(&value) {
        let name = name.trim();
        if name.is_empty() || is_placeholder_name(name) {
            continue;
        }
        let key = author_key(name);
        if !seen.insert(key) {
            continue;
        }
        authors.push(Author {
            name: name.to_string(),
            file_as: None,
            roles: Vec::new(),
        });
    }
    authors
}

fn split_author_string(value: &str) -> Vec<String> {
    let mut authors = Vec::new();
    for chunk in value.split([';', '\n']) {
        for chunk in chunk.split(" & ") {
            for part in chunk.split(" and ").flat_map(|part| part.split(" AND ")) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                if let Some((first, second)) = split_comma_pair(part) {
                    authors.push(first.to_string());
                    authors.push(second.to_string());
                } else {
                    authors.push(part.to_string());
                }
            }
        }
    }
    authors
}

/// Split a single `Last, First`-style comma only when both sides look like
/// full names. This catches author lists such as
/// `Herbert Goldstein, Charles P. Poole` without breaking `Erikson, Steven`.
fn split_comma_pair(value: &str) -> Option<(&str, &str)> {
    if value.matches(',').count() != 1 {
        return None;
    }
    let (first, second) = value.split_once(',')?;
    let first = first.trim();
    let second = second.trim();
    if first.split_whitespace().count() >= 2 && second.split_whitespace().count() >= 2 {
        Some((first, second))
    } else {
        None
    }
}

fn split_subjects(value: &str) -> impl Iterator<Item = String> + '_ {
    value
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn dedupe_subjects(subjects: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    subjects.retain(|subject| seen.insert(subject.to_lowercase()));
}

fn collect_eligible_authors<'a>(
    entries: impl Iterator<Item = rbook::epub::metadata::EpubContributor<'a>>,
    allow_missing_role: bool,
    authors: &mut Vec<Author>,
) {
    let mut seen_names = BTreeSet::new();
    let mut seen_file_as = BTreeSet::new();
    for entry in entries {
        let roles = entry
            .roles()
            .map(|role| role.code().to_string())
            .collect::<Vec<_>>();
        if !eligible_roles(&roles, allow_missing_role) {
            continue;
        }

        let name = entry.value().trim();
        if name.is_empty() || is_placeholder_name(name) {
            continue;
        }
        let file_as = entry
            .file_as()
            .map(str::trim)
            .filter(|value| !value.is_empty() && !is_placeholder_name(value))
            .map(str::to_string);

        let name_key = author_key(name);
        let file_as_key = file_as.as_deref().map(author_key);
        let duplicate = seen_names.contains(&name_key)
            || seen_file_as.contains(&name_key)
            || file_as_key
                .as_ref()
                .is_some_and(|key| seen_names.contains(key) || seen_file_as.contains(key));
        if duplicate {
            continue;
        }

        seen_names.insert(name_key);
        if let Some(key) = file_as_key {
            seen_file_as.insert(key);
        }
        authors.push(Author {
            name: name.to_string(),
            file_as,
            roles,
        });
    }
}

fn eligible_roles(roles: &[String], allow_missing_role: bool) -> bool {
    if roles.is_empty() {
        return allow_missing_role;
    }
    roles
        .iter()
        .any(|role| role.eq_ignore_ascii_case("aut") || role.eq_ignore_ascii_case("author"))
}

fn author_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub(crate) fn is_placeholder_name(name: &str) -> bool {
    let normalized = name.trim().to_lowercase();
    let normalized = normalized
        .trim_matches(|c: char| c.is_ascii_punctuation())
        .trim();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return true;
    }
    matches!(
        normalized.as_str(),
        "unknown"
            | "unknown author"
            | "unknown authors"
            | "author unknown"
            | "authors unknown"
            | "no author"
            | "not available"
            | "various"
            | "various authors"
            | "n/a"
            | "na"
            | "none"
            | "-"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_common_placeholders() {
        for value in [
            "Unknown",
            "Unknown.",
            "Unknown Authors",
            "No Author",
            "N/A",
            "-",
            "  ",
        ] {
            assert!(is_placeholder_name(value), "{value:?}");
        }
        assert!(!is_placeholder_name("Anonymous"));
        assert!(!is_placeholder_name("Mark Twain"));
    }

    #[test]
    fn splits_common_author_lists() {
        assert_eq!(
            split_author_string("George Bachman & Lawrence Narici"),
            ["George Bachman", "Lawrence Narici"]
        );
        assert_eq!(
            split_author_string("Herbert Goldstein, Charles P. Poole & John L. Safko"),
            ["Herbert Goldstein", "Charles P. Poole", "John L. Safko"]
        );
        assert_eq!(
            split_author_string("J. J. Sakurai, Jim Napolitano"),
            ["J. J. Sakurai", "Jim Napolitano"]
        );
    }

    #[test]
    fn keeps_surname_first_names_together() {
        assert_eq!(split_author_string("Erikson, Steven"), ["Erikson, Steven"]);
        assert_eq!(split_author_string("Maas, Sarah J."), ["Maas, Sarah J."]);
        assert_eq!(split_author_string("AT&T"), ["AT&T"]);
    }
}

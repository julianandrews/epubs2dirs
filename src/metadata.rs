use std::collections::BTreeSet;

use anyhow::Context;

use crate::scan::SourceBook;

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

/// Read metadata from an EPUB. Author role filtering happens here.
pub fn read_book(source: &SourceBook) -> anyhow::Result<Book> {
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
}

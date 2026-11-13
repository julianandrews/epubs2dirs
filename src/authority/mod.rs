mod cache;
pub mod loc;
pub(crate) mod name;

use std::collections::BTreeSet;

use crate::metadata::{Author, Book, is_placeholder_name};

pub use loc::LocResolver;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityMatch {
    pub heading: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Matched(AuthorityMatch),
    Ambiguous(Vec<AuthorityMatch>),
    NotFound,
}

pub trait AuthorityResolver {
    fn resolve(&mut self, author: &Author) -> anyhow::Result<Resolution>;

    /// Persist any pending cache entries. Default implementation does nothing.
    fn flush(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorStatus {
    Matched,
    Fallback,
    Ambiguous,
    NoAuthor,
}

#[derive(Debug, Clone)]
pub struct ResolvedAuthor {
    /// Full LC heading when matched, otherwise local fallback heading.
    pub heading: String,
    pub display_name: String,
    pub authority_uri: Option<String>,
    pub status: AuthorStatus,
}

#[derive(Debug, Clone)]
pub struct ResolvedBook {
    pub book: Book,
    pub authors: Vec<ResolvedAuthor>,
}

/// Resolve every author on the book. A resolver/network error is fatal.
/// If the book has no eligible authors, inserts one "Unknown Author" entry.
pub fn resolve_book(
    resolver: &mut dyn AuthorityResolver,
    book: Book,
) -> anyhow::Result<ResolvedBook> {
    if book.authors.is_empty() {
        return Ok(ResolvedBook {
            book,
            authors: vec![unknown_author()],
        });
    }

    let mut authors = Vec::new();
    let mut seen = BTreeSet::new();
    for author in &book.authors {
        let resolved = match resolver.resolve(author)? {
            Resolution::Matched(found) => ResolvedAuthor {
                heading: found.heading,
                display_name: author.name.clone(),
                authority_uri: Some(found.uri),
                status: AuthorStatus::Matched,
            },
            Resolution::Ambiguous(_) => ResolvedAuthor {
                heading: fallback_heading(author),
                display_name: author.name.clone(),
                authority_uri: None,
                status: AuthorStatus::Ambiguous,
            },
            Resolution::NotFound => ResolvedAuthor {
                heading: fallback_heading(author),
                display_name: author.name.clone(),
                authority_uri: None,
                status: AuthorStatus::Fallback,
            },
        };

        let identity = format!(
            "{}|{}",
            resolved.heading.to_lowercase(),
            resolved.authority_uri.as_deref().unwrap_or("")
        );
        if seen.insert(identity) {
            authors.push(resolved);
        }
    }

    if authors.is_empty() {
        authors.push(unknown_author());
    }

    Ok(ResolvedBook { book, authors })
}

/// `file_as` if present and non-empty, else the raw author name.
pub fn fallback_heading(author: &Author) -> String {
    let heading = author
        .file_as
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !is_placeholder_name(value))
        .unwrap_or_else(|| author.name.trim());
    if heading.is_empty() || is_placeholder_name(heading) {
        "Unknown Author".to_string()
    } else {
        heading.to_string()
    }
}

fn unknown_author() -> ResolvedAuthor {
    ResolvedAuthor {
        heading: "Unknown Author".to_string(),
        display_name: "Unknown Author".to_string(),
        authority_uri: None,
        status: AuthorStatus::NoAuthor,
    }
}

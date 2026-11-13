use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

use crate::authority::name::strip_heading_dates;
use crate::authority::{ResolvedAuthor, ResolvedBook};
use crate::config::{AuthorDirStyle, Config};
use crate::fsutil::{sanitize_dir_name, short_hash};

#[derive(Debug, Clone)]
pub struct GroupPlan {
    /// Library root recorded in the managed-directory marker.
    pub source_root: PathBuf,
    /// Output root, e.g. /srv/books/By Author.
    pub root: PathBuf,
    /// Absolute link path -> absolute source file.
    pub links: BTreeMap<PathBuf, PathBuf>,
}

impl GroupPlan {
    pub fn new(source_root: PathBuf, root: PathBuf) -> Self {
        Self {
            source_root,
            root,
            links: BTreeMap::new(),
        }
    }

    /// Returns the previous target if this link path was already present.
    pub fn insert(&mut self, link_path: PathBuf, target: PathBuf) -> Option<PathBuf> {
        self.links.insert(link_path, target)
    }
}

/// Build the author view. Handles sanitization, date-style rendering,
/// multiple authors, Unknown Author, and filename collisions.
pub fn plan_authors(config: &Config, books: &[ResolvedBook]) -> anyhow::Result<GroupPlan> {
    let mut identities: BTreeMap<String, String> = BTreeMap::new();
    for book in books {
        for author in &book.authors {
            identities
                .entry(author_identity(author))
                .or_insert_with(|| author.heading.clone());
        }
    }

    let dirs = resolve_author_dirs(&identities, config.author_dir_style);
    let mut plan = GroupPlan::new(config.root.clone(), config.by_author.clone());

    let mut sorted_books: Vec<&ResolvedBook> = books.iter().collect();
    sorted_books.sort_by(|a, b| {
        a.book
            .source
            .relative_path
            .cmp(&b.book.source.relative_path)
    });

    let mut used_link_keys = BTreeSet::new();
    for resolved_book in sorted_books {
        let target = resolved_book.book.source.path.clone();
        let mut handled = BTreeSet::new();
        for author in &resolved_book.authors {
            let identity = author_identity(author);
            let Some(dir) = dirs.get(&identity) else {
                continue;
            };
            if !handled.insert(dir.clone()) {
                continue;
            }

            let filename = target
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("book.epub"));
            let link_dir = config.by_author.join(dir);
            let link_path =
                unique_link_path(&link_dir, &filename, &target, &plan.links, &used_link_keys);
            used_link_keys.insert(collision_key(&link_path.to_string_lossy()));
            plan.insert(link_path, target.clone());
        }
    }

    Ok(plan)
}

/// Render one LC heading (or fallback heading) as a safe directory name.
/// Applies the date style and filesystem sanitization.
pub fn author_dir_name(heading: &str, style: AuthorDirStyle) -> String {
    let heading = match style {
        AuthorDirStyle::Heading => heading.trim(),
        AuthorDirStyle::HeadingNoDates => return sanitize_dir_name(&strip_heading_dates(heading)),
    };
    sanitize_dir_name(heading)
}

fn author_identity(author: &ResolvedAuthor) -> String {
    match &author.authority_uri {
        Some(uri) => format!("uri:{uri}"),
        None => format!("heading:{}", author.heading.to_lowercase()),
    }
}

fn resolve_author_dirs(
    identities: &BTreeMap<String, String>,
    style: AuthorDirStyle,
) -> BTreeMap<String, String> {
    let mut dirs: BTreeMap<String, String> = identities
        .iter()
        .map(|(identity, heading)| (identity.clone(), author_dir_name(heading, style)))
        .collect();

    // If stripping dates merges different authorities, fall back to the full
    // heading for every entry in that collision group.
    if style == AuthorDirStyle::HeadingNoDates {
        let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (identity, dir) in &dirs {
            by_dir
                .entry(collision_key(dir))
                .or_default()
                .push(identity.clone());
        }
        for group in by_dir.into_values().filter(|group| group.len() > 1) {
            for identity in group {
                if let Some(heading) = identities.get(&identity) {
                    dirs.insert(identity, author_dir_name(heading, AuthorDirStyle::Heading));
                }
            }
        }
    }

    // Any remaining collisions are distinct headings that sanitize to the same
    // name. Add a stable suffix to every member of the collision group.
    let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (identity, dir) in &dirs {
        by_dir
            .entry(collision_key(dir))
            .or_default()
            .push(identity.clone());
    }
    for group in by_dir.into_values().filter(|group| group.len() > 1) {
        for identity in group {
            if let Some(dir) = dirs.get(&identity).cloned() {
                dirs.insert(
                    identity.clone(),
                    with_collision_suffix(&dir, &short_hash(&identity)),
                );
            }
        }
    }

    dirs
}

fn collision_key(value: &str) -> String {
    value.nfkc().collect::<String>().to_lowercase()
}

fn with_collision_suffix(dir: &str, hash: &str) -> String {
    let suffix = format!("~{hash}");
    let max = 200usize.saturating_sub(suffix.len());
    let mut base = dir.to_string();
    if base.len() > max {
        let mut boundary = max;
        while boundary > 0 && !base.is_char_boundary(boundary) {
            boundary -= 1;
        }
        base.truncate(boundary);
    }
    format!("{base}{suffix}")
}

fn unique_link_path(
    link_dir: &Path,
    filename: &Path,
    target: &Path,
    links: &BTreeMap<PathBuf, PathBuf>,
    used_link_keys: &BTreeSet<String>,
) -> PathBuf {
    let first = link_dir.join(filename);
    let first_key = collision_key(&first.to_string_lossy());
    match links.get(&first) {
        Some(existing) if existing == target => return first,
        None if !used_link_keys.contains(&first_key) => return first,
        _ => {}
    }

    let stem = filename
        .file_stem()
        .map(|stem| stem.to_os_string())
        .unwrap_or_else(|| filename.as_os_str().to_os_string());
    let extension = filename.extension().map(|ext| ext.to_os_string());

    for counter in 2.. {
        let mut candidate = stem.clone();
        candidate.push(format!(" ({counter})"));
        if let Some(extension) = &extension {
            candidate.push(".");
            candidate.push(extension);
        }
        let path = link_dir.join(candidate);
        let key = collision_key(&path.to_string_lossy());
        match links.get(&path) {
            Some(existing) if existing == target => return path,
            None if !used_link_keys.contains(&key) => return path,
            _ => continue,
        }
    }
    unreachable!("unbounded filename collision loop")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::AuthorStatus;
    use crate::metadata::{Author, Book};
    use crate::scan::SourceBook;

    fn config(root: &Path) -> Config {
        Config {
            root: root.to_path_buf(),
            by_author: root.join("By Author"),
            author_dir_style: AuthorDirStyle::HeadingNoDates,
            dry_run: false,
            strict: false,
            allow_empty: false,
            allow_partial: false,
        }
    }

    fn resolved_book(root: &Path, relative: &str, authors: Vec<ResolvedAuthor>) -> ResolvedBook {
        let path = root.join(relative);
        ResolvedBook {
            book: Book {
                source: SourceBook {
                    path: path.clone(),
                    relative_path: PathBuf::from(relative),
                },
                title: None,
                authors: vec![Author {
                    name: "Author".to_string(),
                    file_as: None,
                    roles: vec!["aut".to_string()],
                }],
                subjects: vec![],
            },
            authors,
        }
    }

    fn author(heading: &str, uri: Option<&str>) -> ResolvedAuthor {
        ResolvedAuthor {
            heading: heading.to_string(),
            display_name: heading.to_string(),
            authority_uri: uri.map(str::to_string),
            status: AuthorStatus::Matched,
        }
    }

    #[test]
    fn renders_dates_according_to_style() {
        assert_eq!(
            author_dir_name("Twain, Mark, 1835-1910", AuthorDirStyle::HeadingNoDates),
            "Twain, Mark"
        );
        assert_eq!(
            author_dir_name("Twain, Mark, 1835-1910", AuthorDirStyle::Heading),
            "Twain, Mark, 1835-1910"
        );
    }

    #[test]
    fn creates_links_for_multiple_authors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config(root);
        let book = resolved_book(
            root,
            "library/book.epub",
            vec![
                author("Twain, Mark, 1835-1910", Some("n1")),
                author("Clemens, Olivia Langdon, 1845-1904", Some("n2")),
            ],
        );
        let plan = plan_authors(&config, &[book]).unwrap();
        assert_eq!(plan.links.len(), 2);
        assert!(
            plan.links
                .contains_key(&root.join("By Author/Twain, Mark/book.epub"))
        );
    }

    #[test]
    fn deduplicates_same_author_identity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config(root);
        let book = resolved_book(
            root,
            "library/book.epub",
            vec![
                author("Twain, Mark, 1835-1910", Some("n1")),
                author("Twain, Mark, 1835-1910", Some("n1")),
            ],
        );
        let plan = plan_authors(&config, &[book]).unwrap();
        assert_eq!(plan.links.len(), 1);
    }

    #[test]
    fn suffixes_filename_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config(root);
        let a = resolved_book(
            root,
            "library/a/book.epub",
            vec![author("Twain, Mark", Some("n1"))],
        );
        let b = resolved_book(
            root,
            "library/b/book.epub",
            vec![author("Twain, Mark", Some("n1"))],
        );
        let plan = plan_authors(&config, &[a, b]).unwrap();
        assert_eq!(plan.links.len(), 2);
        assert!(
            plan.links
                .contains_key(&root.join("By Author/Twain, Mark/book.epub"))
        );
        assert!(
            plan.links
                .contains_key(&root.join("By Author/Twain, Mark/book (2).epub"))
        );
    }

    #[test]
    fn suffixes_case_insensitive_filename_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config(root);
        let a = resolved_book(
            root,
            "library/a/Book.epub",
            vec![author("Twain, Mark", Some("n1"))],
        );
        let b = resolved_book(
            root,
            "library/b/book.epub",
            vec![author("Twain, Mark", Some("n1"))],
        );
        let plan = plan_authors(&config, &[a, b]).unwrap();
        assert_eq!(plan.links.len(), 2);
        assert!(
            plan.links
                .contains_key(&root.join("By Author/Twain, Mark/Book.epub"))
        );
        assert!(
            plan.links
                .contains_key(&root.join("By Author/Twain, Mark/book (2).epub"))
        );
    }

    #[test]
    fn date_stripping_collisions_fall_back_to_full_headings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = config(root);
        let a = resolved_book(
            root,
            "library/a/book.epub",
            vec![author("Smith, John, 1950-", Some("n1"))],
        );
        let b = resolved_book(
            root,
            "library/b/book.epub",
            vec![author("Smith, John, 1960-", Some("n2"))],
        );
        let plan = plan_authors(&config, &[a, b]).unwrap();
        let paths: Vec<String> = plan
            .links
            .keys()
            .map(|path| path.display().to_string())
            .collect();
        assert!(paths.iter().any(|path| path.contains("Smith, John, 1950-")));
        assert!(paths.iter().any(|path| path.contains("Smith, John, 1960-")));
    }
}

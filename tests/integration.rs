#![cfg(unix)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Creator, EpubVersion, write_epub, write_epub_with_contributors};
use epubs2dirs::authority::{AuthorityMatch, AuthorityResolver, Resolution};
use epubs2dirs::config::{AuthorDirStyle, Config};
use epubs2dirs::engine::Engine;
use epubs2dirs::metadata::{Author, Book, read_book};
use epubs2dirs::scan::SourceBook;

struct FakeResolver {
    matches: HashMap<String, Resolution>,
}

impl FakeResolver {
    fn new() -> Self {
        Self {
            matches: HashMap::new(),
        }
    }

    fn with(mut self, name: &str, heading: &str, uri: &str) -> Self {
        self.matches.insert(
            name.to_string(),
            Resolution::Matched(AuthorityMatch {
                heading: heading.to_string(),
                uri: uri.to_string(),
            }),
        );
        self
    }
}

impl AuthorityResolver for FakeResolver {
    fn resolve(&mut self, author: &Author) -> anyhow::Result<Resolution> {
        Ok(self
            .matches
            .get(&author.name)
            .cloned()
            .unwrap_or(Resolution::NotFound))
    }
}

struct FlushCounter {
    flushes: Arc<AtomicUsize>,
}

impl AuthorityResolver for FlushCounter {
    fn resolve(&mut self, _author: &Author) -> anyhow::Result<Resolution> {
        Ok(Resolution::NotFound)
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        self.flushes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn config(root: &Path, by_author: &Path) -> Config {
    let root = fs::canonicalize(root).unwrap();
    let by_author = by_author
        .strip_prefix(root.as_path())
        .map(|relative| root.join(relative))
        .unwrap_or_else(|_| by_author.to_path_buf());
    Config {
        root,
        by_author,
        author_dir_style: AuthorDirStyle::HeadingNoDates,
        dry_run: false,
        strict: false,
        allow_empty: false,
        allow_partial: false,
    }
}

fn source(path: &Path, root: &Path) -> SourceBook {
    SourceBook {
        path: path.to_path_buf(),
        relative_path: path.strip_prefix(root).unwrap().to_path_buf(),
    }
}

fn read_required(source: SourceBook) -> Book {
    read_book(&source)
        .unwrap()
        .expect("test book should have metadata")
}

fn fixture(name: &str) -> SourceBook {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    SourceBook {
        relative_path: PathBuf::from(name),
        path,
    }
}

fn write_book(
    root: &Path,
    relative: &str,
    version: EpubVersion,
    creators: &[Creator<'_>],
) -> PathBuf {
    let path = root.join(relative);
    write_epub(&path, version, creators, &["Test subject"]);
    path
}

#[test]
fn reads_epub2_and_epub3_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let epub2 = write_book(
        temp.path(),
        "epub2.epub",
        EpubVersion::Epub2,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    let book = read_required(source(&epub2, temp.path()));
    assert_eq!(book.title.as_deref(), Some("Test Book"));
    assert_eq!(book.authors.len(), 1);
    assert_eq!(book.authors[0].name, "Mark Twain");
    assert_eq!(book.authors[0].file_as.as_deref(), Some("Twain, Mark"));
    assert_eq!(book.authors[0].roles, vec!["aut"]);
    assert_eq!(book.subjects, vec!["Test subject"]);

    let epub3 = write_book(
        temp.path(),
        "epub3.epub",
        EpubVersion::Epub3,
        &[Creator::author(
            "Ursula K. Le Guin",
            Some("Le Guin, Ursula K."),
        )],
    );
    let book = read_required(source(&epub3, temp.path()));
    assert_eq!(book.authors[0].name, "Ursula K. Le Guin");
    assert_eq!(
        book.authors[0].file_as.as_deref(),
        Some("Le Guin, Ursula K.")
    );
    assert_eq!(book.authors[0].roles, vec!["aut"]);
}

#[test]
fn reads_pdf_and_djvu_metadata() {
    let pdf = read_required(fixture("metadata.pdf"));
    assert_eq!(pdf.title.as_deref(), Some("Test PDF Book"));
    assert_eq!(
        pdf.authors
            .iter()
            .map(|author| author.name.as_str())
            .collect::<Vec<_>>(),
        ["Jane Doe", "John Smith"]
    );

    let djvu = read_required(fixture("metadata.djvu"));
    assert_eq!(djvu.title.as_deref(), Some("Test DJVU Book"));
    assert_eq!(
        djvu.authors
            .iter()
            .map(|author| author.name.as_str())
            .collect::<Vec<_>>(),
        ["Jane Doe", "John Smith"]
    );
}

#[test]
fn skips_books_without_metadata() {
    assert!(read_book(&fixture("no-metadata.pdf")).unwrap().is_none());
    assert!(read_book(&fixture("no-metadata.djvu")).unwrap().is_none());
}

#[test]
fn engine_links_pdf_and_djvu_authors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    fs::copy(fixture("metadata.pdf").path, library.join("metadata.pdf")).unwrap();
    fs::copy(fixture("metadata.djvu").path, library.join("metadata.djvu")).unwrap();

    let resolver = FakeResolver::new()
        .with("Jane Doe", "Doe, Jane", "n1")
        .with("John Smith", "Smith, John", "n2");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 2);
    assert_eq!(report.books, 2);
    assert_eq!(report.skipped, 0);
    for author in ["Doe, Jane", "Smith, John"] {
        assert!(by_author.join(author).join("metadata.pdf").is_symlink());
        assert!(by_author.join(author).join("metadata.djvu").is_symlink());
    }
}

#[test]
fn engine_skips_metadata_poor_books_without_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    fs::copy(
        fixture("no-metadata.pdf").path,
        library.join("no-metadata.pdf"),
    )
    .unwrap();
    fs::copy(
        fixture("no-metadata.djvu").path,
        library.join("no-metadata.djvu"),
    )
    .unwrap();

    let mut engine = Engine::new(config(&root, &by_author), Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 2);
    assert_eq!(report.books, 0);
    assert_eq!(report.skipped, 2);
    assert_eq!(report.metadata_errors, 0);
    assert!(!by_author.join("Unknown Author").exists());
}

#[test]
fn engine_skips_unreadable_pdf_without_unknown_author_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("broken.pdf"), b"not a pdf").unwrap();

    let mut engine = Engine::new(config(&root, &by_author), Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 1);
    assert_eq!(report.books, 0);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.metadata_errors, 1);
    assert!(!by_author.join("Unknown Author").exists());
}

#[test]
fn filters_placeholder_authors_and_handles_missing_creators() {
    let temp = tempfile::tempdir().unwrap();
    let unknown = write_book(
        temp.path(),
        "unknown.epub",
        EpubVersion::Epub3,
        &[Creator::author("Unknown", None)],
    );
    assert!(
        read_required(source(&unknown, temp.path()))
            .authors
            .is_empty()
    );

    let missing = write_book(temp.path(), "missing.epub", EpubVersion::Epub3, &[]);
    assert!(
        read_required(source(&missing, temp.path()))
            .authors
            .is_empty()
    );
}

#[test]
fn contributors_require_author_role_and_duplicate_creators_are_merged() {
    let temp = tempfile::tempdir().unwrap();

    let contributor_only = temp.path().join("contributor.epub");
    write_epub_with_contributors(
        &contributor_only,
        EpubVersion::Epub3,
        &[],
        &[Creator {
            name: "Jane Editor",
            file_as: None,
            role: None,
        }],
        &[],
    );
    assert!(
        read_required(source(&contributor_only, temp.path()))
            .authors
            .is_empty()
    );

    let contributor_author = temp.path().join("contributor-author.epub");
    write_epub_with_contributors(
        &contributor_author,
        EpubVersion::Epub3,
        &[],
        &[Creator {
            name: "Jane Author",
            file_as: None,
            role: Some("aut"),
        }],
        &[],
    );
    let book = read_required(source(&contributor_author, temp.path()));
    assert_eq!(book.authors.len(), 1);
    assert_eq!(book.authors[0].name, "Jane Author");

    let duplicate = temp.path().join("duplicate.epub");
    write_epub(
        &duplicate,
        EpubVersion::Epub3,
        &[
            Creator::author("Mark Twain", Some("Twain, Mark")),
            Creator {
                name: "Mark Twain",
                file_as: None,
                role: Some("aut"),
            },
        ],
        &[],
    );
    assert_eq!(
        read_required(source(&duplicate, temp.path())).authors.len(),
        1
    );
}

#[test]
fn empty_scan_refuses_to_prune_without_allow_empty() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    let book_path = write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    engine.run_once().unwrap();
    assert!(by_author.join("Twain, Mark/book.epub").is_symlink());

    fs::remove_file(&book_path).unwrap();
    let mut engine = Engine::new(config(&root, &by_author), Box::new(FakeResolver::new()));
    let err = engine.run_once().unwrap_err();
    assert!(err.to_string().contains("scan found no supported books"));
    assert!(by_author.join("Twain, Mark/book.epub").is_symlink());

    let mut config = config(&root, &by_author);
    config.allow_empty = true;
    let mut engine = Engine::new(config, Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 0);
    assert_eq!(report.apply.as_ref().unwrap().removed, 1);
    assert!(!by_author.join("Twain, Mark/book.epub").exists());
}

#[cfg(unix)]
#[test]
fn symlinked_sources_require_allow_partial() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    let book_path = write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    symlink(&book_path, library.join("link.epub")).unwrap();

    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    let err = engine.run_once().unwrap_err();
    assert!(err.to_string().contains("scan is incomplete"));

    let mut config = config(&root, &by_author);
    config.allow_partial = true;
    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config, Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 1);
    assert!(by_author.join("Twain, Mark/book.epub").is_symlink());
}

#[cfg(unix)]
#[test]
fn strict_scan_incomplete_does_not_apply() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    let book_path = write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    symlink(&book_path, library.join("link.epub")).unwrap();

    let mut config = config(&root, &by_author);
    config.allow_partial = true;
    config.strict = true;
    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config, Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert!(report.strict_failed());
    assert!(report.apply.is_none());
    assert!(!by_author.exists());
}

#[test]
fn strict_metadata_error_does_not_apply() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("broken.epub"), b"not a zip").unwrap();

    let mut config = config(&root, &by_author);
    config.strict = true;
    let mut engine = Engine::new(config, Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert!(report.strict_failed());
    assert!(report.apply.is_none());
    assert_eq!(report.metadata_errors, 1);
    assert!(!by_author.exists());
}

#[test]
fn unmarked_output_is_rejected_before_scanning() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    fs::create_dir_all(&by_author).unwrap();
    fs::write(by_author.join("keep.txt"), b"keep").unwrap();

    let mut engine = Engine::new(config(&root, &by_author), Box::new(FakeResolver::new()));
    let err = engine.run_once().unwrap_err();
    assert!(err.to_string().contains("refusing to manage"));
    assert!(by_author.join("keep.txt").exists());
}

#[test]
fn engine_creates_links_idempotently_and_reconciles() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();

    write_book(
        &library,
        "twain.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );
    write_book(
        &library,
        "asimov.epub",
        EpubVersion::Epub2,
        &[Creator::author("Isaac Asimov", None)],
    );
    let config = config(&root, &by_author);

    let resolver = FakeResolver::new()
        .with("Mark Twain", "Twain, Mark, 1835-1910", "n1")
        .with("Isaac Asimov", "Asimov, Isaac, 1920-1992", "n2");
    let mut engine = Engine::new(config.clone(), Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 2);
    assert_eq!(report.metadata_errors, 0);
    assert_eq!(report.unique_authors, 2);
    assert_eq!(report.matched, 2);
    assert_eq!(report.fallback, 0);
    assert_eq!(report.apply.as_ref().unwrap().created, 2);

    let twain = by_author.join("Twain, Mark/twain.epub");
    let asimov = by_author.join("Asimov, Isaac/asimov.epub");
    assert!(twain.is_symlink());
    assert!(asimov.is_symlink());
    assert_eq!(
        fs::read_link(&twain).unwrap(),
        PathBuf::from("../../library/twain.epub")
    );

    let report = engine.run_once().unwrap();
    assert_eq!(report.apply.as_ref().unwrap().created, 0);
    assert_eq!(report.apply.as_ref().unwrap().unchanged, 2);

    fs::remove_file(library.join("asimov.epub")).unwrap();
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 1);
    assert_eq!(report.apply.as_ref().unwrap().removed, 1);
    assert!(!asimov.exists());
    assert!(!by_author.join("Asimov, Isaac").exists());

    write_book(
        &library,
        "unknown.epub",
        EpubVersion::Epub3,
        &[Creator::author("Unknown", None)],
    );
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 2);
    assert!(by_author.join("Unknown Author/unknown.epub").is_symlink());
    assert_eq!(report.unique_authors, 1);
}

#[test]
fn multiple_authors_and_filename_collisions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(library.join("a")).unwrap();
    fs::create_dir_all(library.join("b")).unwrap();

    write_book(
        &library,
        "a/book.epub",
        EpubVersion::Epub3,
        &[
            Creator::author("Mark Twain", Some("Twain, Mark")),
            Creator::author("Charles Dickens", None),
        ],
    );
    write_book(
        &library,
        "b/book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );

    let resolver = FakeResolver::new()
        .with("Mark Twain", "Twain, Mark, 1835-1910", "n1")
        .with("Charles Dickens", "Dickens, Charles, 1812-1870", "n2");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.apply.as_ref().unwrap().created, 3);

    assert!(by_author.join("Twain, Mark/book.epub").is_symlink());
    assert!(by_author.join("Twain, Mark/book (2).epub").is_symlink());
    assert!(by_author.join("Dickens, Charles/book.epub").is_symlink());
    assert_eq!(
        fs::read_link(by_author.join("Twain, Mark/book.epub")).unwrap(),
        PathBuf::from("../../library/a/book.epub")
    );
    assert_eq!(
        fs::read_link(by_author.join("Twain, Mark/book (2).epub")).unwrap(),
        PathBuf::from("../../library/b/book.epub")
    );
}

#[test]
fn dry_run_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );

    let mut config = config(&root, &by_author);
    config.dry_run = true;
    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config, Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.apply.as_ref().unwrap().created, 1);
    assert!(!by_author.exists());
}

#[test]
fn dry_run_does_not_flush_authority_cache() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Pirateaba", None)],
    );

    let mut config = config(&root, &by_author);
    config.dry_run = true;
    let flushes = Arc::new(AtomicUsize::new(0));
    let resolver = FlushCounter {
        flushes: flushes.clone(),
    };
    let mut engine = Engine::new(config, Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert!(report.dry_run);
    assert_eq!(flushes.load(Ordering::Relaxed), 0);
    assert_eq!(report.apply.as_ref().unwrap().created, 1);
    assert!(!by_author.exists());
}

#[test]
fn strict_mode_skips_apply_on_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Pirateaba", None)],
    );

    let mut config = config(&root, &by_author);
    config.strict = true;
    let mut engine = Engine::new(config, Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert!(report.strict_failed());
    assert!(report.apply.is_none());
    assert!(!by_author.exists());
    assert_eq!(report.fallback, 1);
}

#[test]
fn metadata_errors_still_produce_unknown_author_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("broken.epub"), b"not a zip").unwrap();

    let mut engine = Engine::new(config(&root, &by_author), Box::new(FakeResolver::new()));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 1);
    assert_eq!(report.metadata_errors, 1);
    assert!(by_author.join("Unknown Author/broken.epub").is_symlink());
}

#[test]
fn output_inside_root_is_excluded_from_scan() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Books");
    let library = root.join("library");
    let by_author = root.join("By Author");
    fs::create_dir_all(&library).unwrap();
    write_book(
        &library,
        "book.epub",
        EpubVersion::Epub3,
        &[Creator::author("Mark Twain", Some("Twain, Mark"))],
    );

    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    engine.run_once().unwrap();

    // A regular EPUB deliberately placed in the managed tree must not be
    // scanned; symlinks alone would not prove the exclusion is working.
    fs::create_dir_all(by_author.join("Intruder")).unwrap();
    fs::write(by_author.join("Intruder/Intruder.epub"), b"not a real epub").unwrap();

    let resolver = FakeResolver::new().with("Mark Twain", "Twain, Mark, 1835-1910", "n1");
    let mut engine = Engine::new(config(&root, &by_author), Box::new(resolver));
    let report = engine.run_once().unwrap();
    assert_eq!(report.scanned, 1);
    assert_eq!(report.apply.as_ref().unwrap().unchanged, 1);
    assert!(by_author.join("Intruder/Intruder.epub").exists());
}

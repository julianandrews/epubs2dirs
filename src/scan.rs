use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use walkdir::WalkDir;

use crate::fsutil::canonicalize_allow_missing;

#[derive(Debug, Clone)]
pub struct SourceBook {
    /// Absolute path to a regular supported book file.
    pub path: PathBuf,
    /// Path relative to the library root; used for ordering and reports.
    pub relative_path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookFormat {
    Epub,
    Pdf,
    Djvu,
}

impl BookFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension().and_then(|ext| ext.to_str())?;
        if extension.eq_ignore_ascii_case("epub") {
            Some(Self::Epub)
        } else if extension.eq_ignore_ascii_case("pdf") {
            Some(Self::Pdf)
        } else if extension.eq_ignore_ascii_case("djvu") || extension.eq_ignore_ascii_case("djv") {
            Some(Self::Djvu)
        } else {
            None
        }
    }
}

impl SourceBook {
    pub fn format(&self) -> Option<BookFormat> {
        BookFormat::from_path(&self.path)
    }
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub books: Vec<SourceBook>,
    pub warnings: Vec<String>,
    /// True when the walker or a per-file operation was skipped or failed, so
    /// the returned book list may be incomplete.
    pub incomplete: bool,
}

/// Recursively scan `root`, excluding every path in `excludes`.
/// Paths outside `root` are ignored with a warning.
pub fn scan(root: &Path, excludes: &[PathBuf]) -> anyhow::Result<ScanReport> {
    if root.as_os_str().is_empty() {
        bail!("library root must not be empty");
    }
    let root = fs::canonicalize(root)
        .with_context(|| format!("resolve library root {}", root.display()))?;
    let metadata =
        fs::metadata(&root).with_context(|| format!("stat library root {}", root.display()))?;
    if !metadata.is_dir() {
        bail!("library root is not a directory: {}", root.display());
    }

    let mut warnings = Vec::new();
    let mut incomplete = false;
    let mut exclude_paths = Vec::with_capacity(excludes.len());
    for exclude in excludes {
        let canonical = canonicalize_allow_missing(exclude)
            .with_context(|| format!("resolve exclude path {}", exclude.display()))?;
        if canonical == root || !canonical.starts_with(&root) {
            warnings.push(format!(
                "ignoring exclusion outside library root: {}",
                exclude.display()
            ));
            continue;
        }
        exclude_paths.push(canonical);
    }

    let mut seen = BTreeSet::new();
    let mut books = Vec::new();

    let walker = WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() > 0 && entry.file_name().to_string_lossy().starts_with('.') {
                return false;
            }
            !exclude_paths
                .iter()
                .any(|exclude| entry.path().starts_with(exclude))
        });

    for result in walker {
        let entry = match result {
            Ok(entry) => entry,
            Err(err) => {
                let path = err
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| root.display().to_string());
                if err.path().is_some_and(|p| p == root) {
                    return Err(err)
                        .with_context(|| format!("scan library root {}", root.display()));
                }
                warnings.push(format!("scan error near {path}: {err}"));
                incomplete = true;
                continue;
            }
        };

        let path = entry.path();
        let format = BookFormat::from_path(path);

        if entry.file_type().is_symlink() {
            if format.is_some() {
                warnings.push(format!("skipping symlinked book: {}", path.display()));
                incomplete = true;
            } else if path.is_dir() {
                warnings.push(format!("skipping symlinked directory: {}", path.display()));
                incomplete = true;
            }
            continue;
        }

        if !entry.file_type().is_file() || format.is_none() {
            continue;
        }

        let absolute = match path.canonicalize() {
            Ok(absolute) => absolute,
            Err(err) => {
                warnings.push(format!(
                    "cannot resolve book path {}: {err}",
                    path.display()
                ));
                incomplete = true;
                continue;
            }
        };
        if !seen.insert(absolute.clone()) {
            continue;
        }
        let relative_path = path
            .strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.to_path_buf());
        books.push(SourceBook {
            path: absolute,
            relative_path,
        });
    }

    books.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    Ok(ScanReport {
        books,
        warnings,
        incomplete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_root() {
        assert!(scan(Path::new(""), &[]).is_err());
    }

    #[test]
    fn scans_supported_books_case_insensitively_and_skips_hidden_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("visible")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join("visible/book.EPUB"), b"x").unwrap();
        fs::write(root.join("visible/book.PDF"), b"x").unwrap();
        fs::write(root.join("visible/book.DJVU"), b"x").unwrap();
        fs::write(root.join("visible/book.djv"), b"x").unwrap();
        fs::write(root.join("visible/not-a-book.txt"), b"x").unwrap();
        fs::write(root.join(".hidden/book.epub"), b"x").unwrap();

        let report = scan(root, &[]).unwrap();
        assert_eq!(report.books.len(), 4);
        assert_eq!(
            report.books[0].relative_path,
            PathBuf::from("visible/book.DJVU")
        );
        assert_eq!(
            report.books[1].relative_path,
            PathBuf::from("visible/book.EPUB")
        );
        assert_eq!(
            report.books[2].relative_path,
            PathBuf::from("visible/book.PDF")
        );
        assert_eq!(
            report.books[3].relative_path,
            PathBuf::from("visible/book.djv")
        );
    }

    #[test]
    fn excludes_multiple_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("library")).unwrap();
        fs::create_dir_all(root.join("By Author")).unwrap();
        fs::create_dir_all(root.join("By Genre")).unwrap();
        fs::write(root.join("library/book.epub"), b"x").unwrap();
        fs::write(root.join("By Author/skip.epub"), b"x").unwrap();
        fs::write(root.join("By Genre/skip.epub"), b"x").unwrap();

        let report = scan(root, &[root.join("By Author"), root.join("By Genre")]).unwrap();
        assert_eq!(report.books.len(), 1);
        assert_eq!(
            report.books[0].relative_path,
            PathBuf::from("library/book.epub")
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinked_books_and_marks_scan_incomplete() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("real.epub"), b"x").unwrap();
        symlink(root.join("real.epub"), root.join("link.epub")).unwrap();

        let report = scan(root, &[]).unwrap();
        assert_eq!(report.books.len(), 1);
        assert_eq!(report.books[0].relative_path, PathBuf::from("real.epub"));
        assert!(report.incomplete);
        assert_eq!(report.warnings.len(), 1);
    }

    #[test]
    fn ignores_exclusions_outside_or_equal_to_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("books");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("book.epub"), b"x").unwrap();

        let report = scan(&root, &[temp.path().to_path_buf(), root.clone()]).unwrap();
        assert_eq!(report.books.len(), 1);
        assert!(!report.incomplete);
        assert_eq!(report.warnings.len(), 2);
    }
}

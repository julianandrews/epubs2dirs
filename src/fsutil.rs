use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};

/// Make a path absolute without collapsing `..` before the OS can resolve
/// symlink components.
pub(crate) fn absolute_raw(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    }
}

/// Canonicalize a path, allowing the final components to be missing.
///
/// The nearest existing ancestor is canonicalized and the missing components
/// are appended. This is used for the managed output directory before it has
/// been created.
pub(crate) fn canonicalize_allow_missing(path: &Path) -> io::Result<PathBuf> {
    let absolute = absolute_raw(path);
    if let Ok(canonical) = fs::canonicalize(&absolute) {
        return Ok(canonical);
    }

    let mut missing: Vec<OsString> = Vec::new();
    let mut current = absolute.as_path();
    loop {
        if fs::symlink_metadata(current).is_ok() {
            let mut base = fs::canonicalize(current)?;
            for part in missing.iter().rev() {
                base.push(part);
            }
            return Ok(base);
        }
        let Some(name) = current.file_name() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no existing ancestor for {}", absolute.display()),
            ));
        };
        missing.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no existing ancestor for {}", absolute.display()),
            ));
        };
        current = parent;
    }
}

/// Build a safe directory name for an author heading.
pub(crate) fn sanitize_dir_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut last_was_space = false;
    for ch in name.chars() {
        let ch = match ch {
            '/' | '\\' => '-',
            c if c.is_control() => ' ',
            c => c,
        };
        if ch.is_whitespace() {
            if !last_was_space {
                cleaned.push(' ');
                last_was_space = true;
            }
        } else {
            cleaned.push(ch);
            last_was_space = false;
        }
    }

    // Trim leading whitespace/dots and trailing whitespace. Keep trailing
    // periods: they are part of LC initials ("C. J."), and this tool is
    // Unix-first. Windows portability handles trailing dots separately.
    let mut cleaned = cleaned
        .trim_start_matches(|c: char| c.is_whitespace() || c == '.')
        .trim_end_matches(char::is_whitespace)
        .to_string();
    if cleaned.is_empty() {
        return "Unknown Author".to_string();
    }
    #[cfg(windows)]
    {
        if cleaned.ends_with('.') {
            cleaned.pop();
            cleaned.push('_');
        }
    }

    // Keep names portable: Windows refuses these names regardless of extension.
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or(&cleaned)
        .trim()
        .to_ascii_uppercase();
    if is_windows_reserved(&stem) {
        if let Some((first, rest)) = cleaned.split_once('.') {
            cleaned = format!("{first}_.{rest}");
        } else {
            cleaned.push('_');
        }
    }

    if cleaned.len() > 200 {
        let hash = short_hash(name);
        let suffix = format!("~{hash}");
        let max = 200usize.saturating_sub(suffix.len());
        let mut boundary = max.min(cleaned.len());
        while boundary > 0 && !cleaned.is_char_boundary(boundary) {
            boundary -= 1;
        }
        cleaned.truncate(boundary);
        cleaned.push_str(&suffix);
    }

    cleaned
}

fn is_windows_reserved(stem: &str) -> bool {
    matches!(
        stem,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn short_hash(value: &str) -> String {
    format!("{:016x}", fnv1a_64(value.as_bytes()))
}

pub(crate) fn unique_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{counter}", std::process::id())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Compute the relative path from a link's parent directory to its target.
pub(crate) fn relative_target(target: &Path, link_parent: &Path) -> anyhow::Result<PathBuf> {
    let relative = pathdiff::diff_paths(target, link_parent).with_context(|| {
        format!(
            "compute relative path from {} to {}",
            link_parent.display(),
            target.display()
        )
    })?;
    if relative.as_os_str().is_empty() {
        bail!(
            "empty relative symlink target from {} to {}",
            link_parent.display(),
            target.display()
        );
    }
    Ok(relative)
}

/// Lexical containment check after both paths have been normalized.
pub(crate) fn path_is_within(path: &Path, ancestor: &Path) -> bool {
    path.starts_with(ancestor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_path_separators_and_empty_names() {
        assert_eq!(sanitize_dir_name("AC/DC"), "AC-DC");
        assert_eq!(sanitize_dir_name("  ...  "), "Unknown Author");
        assert!(sanitize_dir_name("CON").ends_with('_'));
        assert_eq!(sanitize_dir_name("CON.txt"), "CON_.txt");
        assert_eq!(sanitize_dir_name("Cherryh, C. J."), "Cherryh, C. J.");
    }

    #[test]
    fn truncates_long_names() {
        let long = "a".repeat(300);
        let result = sanitize_dir_name(&long);
        assert!(result.len() <= 200);
        assert!(result.contains('~'));
    }

    #[test]
    fn computes_relative_targets() {
        let target = Path::new("/books/original/book.epub");
        let parent = Path::new("/books/By Author/Author");
        assert_eq!(
            relative_target(target, parent).unwrap(),
            PathBuf::from("../../original/book.epub")
        );
    }

    #[cfg(unix)]
    #[test]
    fn canonicalize_missing_respects_symlink_parent_components() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        fs::create_dir_all(target.join("sub")).unwrap();
        let link_parent = temp.path().join("a");
        fs::create_dir_all(&link_parent).unwrap();
        std::os::unix::fs::symlink(target.join("sub"), link_parent.join("link")).unwrap();

        let path = link_parent.join("link/../new");
        let resolved = canonicalize_allow_missing(&path).unwrap();
        assert_eq!(resolved, target.join("new"));
    }
}

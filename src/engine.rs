use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, bail};

use crate::apply::{ApplyOptions, ApplyReport, acquire_lock, apply, has_managed_links, validate};
use crate::authority::{AuthorStatus, AuthorityResolver, LocResolver, ResolvedBook, resolve_book};
use crate::config::Config;
use crate::group::{GroupPlan, plan_authors};
use crate::metadata::{Book, read_book};
use crate::scan::{BookFormat, scan};

#[derive(Debug, Default)]
pub struct RunReport {
    pub scanned: usize,
    pub books: usize,
    /// Files skipped because they carried no usable metadata.
    pub skipped: usize,
    pub metadata_errors: usize,
    pub unique_authors: usize,
    pub matched: usize,
    pub fallback: usize,
    pub ambiguous: usize,
    pub dry_run: bool,
    pub apply: Option<ApplyReport>,
    pub warnings: Vec<String>,
    pub unresolved_authors: Vec<String>,
    /// Populated only when --strict is active.
    pub strict_violations: Vec<String>,
}

impl RunReport {
    pub fn strict_failed(&self) -> bool {
        !self.strict_violations.is_empty()
    }
}

pub struct Engine {
    config: Config,
    resolver: Box<dyn AuthorityResolver>,
}

impl Engine {
    /// Test/embedding constructor with an injected resolver.
    pub fn new(config: Config, resolver: Box<dyn AuthorityResolver>) -> Self {
        Self { config, resolver }
    }

    /// Production constructor: builds LocResolver with the default cache path.
    pub fn from_config(config: Config) -> anyhow::Result<Self> {
        let resolver = LocResolver::new(default_cache_path())?;
        Ok(Self::new(config, Box::new(resolver)))
    }

    /// Run one scan/resolve/apply cycle. Intended to be callable repeatedly
    /// by a future watch loop.
    pub fn run_once(&mut self) -> anyhow::Result<RunReport> {
        let _lock = if self.config.dry_run {
            None
        } else {
            Some(acquire_lock(&self.config.root, &self.config.by_author)?)
        };

        // Validate ownership before doing any scanning or network work.
        let empty_plan = GroupPlan::new(self.config.root.clone(), self.config.by_author.clone());
        validate(&empty_plan)?;

        let excludes = self.config.managed_roots();
        let scan = scan(&self.config.root, &excludes)?;

        for warning in &scan.warnings {
            tracing::warn!("{warning}");
        }
        if scan.incomplete && !self.config.allow_partial {
            bail!(
                "scan is incomplete ({} warning(s)); fix the errors or pass --allow-partial",
                scan.warnings.len()
            );
        }
        if scan.books.is_empty()
            && !self.config.allow_empty
            && has_managed_links(&self.config.by_author)?
        {
            bail!(
                "scan found no supported books but {} contains managed links; pass --allow-empty to prune",
                self.config.by_author.display()
            );
        }

        let mut report = RunReport {
            scanned: scan.books.len(),
            dry_run: self.config.dry_run,
            warnings: scan.warnings,
            ..RunReport::default()
        };

        if scan.incomplete && self.config.strict {
            report
                .strict_violations
                .push("scan incomplete: not applying".to_string());
            return Ok(report);
        }

        let mut books = Vec::with_capacity(scan.books.len());
        for source in scan.books {
            match read_book(&source) {
                Ok(Some(book)) => books.push(book),
                Ok(None) => {
                    report.skipped += 1;
                    let message = format!("{}: no usable metadata", source.path.display());
                    tracing::warn!(path = %source.path.display(), "skipping book without metadata");
                    report.warnings.push(message);
                }
                Err(err) => {
                    report.metadata_errors += 1;
                    let message = format!("{}: {err:#}", source.path.display());
                    tracing::warn!(path = %source.path.display(), error = %err, "metadata error");
                    report.warnings.push(format!("metadata error: {message}"));
                    if self.config.strict {
                        report
                            .strict_violations
                            .push(format!("metadata error: {message}"));
                    }
                    if source.format() == Some(BookFormat::Epub) {
                        books.push(Book {
                            source,
                            title: None,
                            authors: Vec::new(),
                            subjects: Vec::new(),
                        });
                    } else {
                        report.skipped += 1;
                    }
                }
            }
        }

        let mut resolved_books: Vec<ResolvedBook> = Vec::with_capacity(books.len());
        let mut author_states: BTreeMap<String, AuthorStatus> = BTreeMap::new();
        let mut unresolved: BTreeMap<String, String> = BTreeMap::new();

        for book in books {
            let resolved = match resolve_book(self.resolver.as_mut(), book) {
                Ok(resolved) => resolved,
                Err(err) => {
                    if !self.config.dry_run
                        && let Err(flush_err) = self.resolver.flush()
                    {
                        tracing::warn!(error = %flush_err, "flush authority cache after resolution error");
                    }
                    return Err(err).context("resolve authors");
                }
            };

            for author in &resolved.authors {
                if author.status == AuthorStatus::NoAuthor {
                    continue;
                }
                let key = match &author.authority_uri {
                    Some(uri) => format!("uri:{uri}"),
                    None => format!("heading:{}", author.heading.to_lowercase()),
                };
                author_states
                    .entry(key)
                    .and_modify(|status| {
                        if status_rank(author.status) > status_rank(*status) {
                            *status = author.status;
                        }
                    })
                    .or_insert(author.status);

                if matches!(
                    author.status,
                    AuthorStatus::Fallback | AuthorStatus::Ambiguous
                ) {
                    unresolved
                        .entry(author.display_name.to_lowercase())
                        .or_insert_with(|| {
                            format!(
                                "{}: {} -> {}",
                                status_label(author.status),
                                author.display_name,
                                author.heading
                            )
                        });
                }
            }
            resolved_books.push(resolved);
        }

        if !self.config.dry_run
            && let Err(err) = self.resolver.flush()
        {
            report
                .warnings
                .push(format!("flush authority cache: {err:#}"));
        }

        report.books = resolved_books.len();
        report.unique_authors = author_states.len();
        for status in author_states.values() {
            match status {
                AuthorStatus::Matched => report.matched += 1,
                AuthorStatus::Fallback => report.fallback += 1,
                AuthorStatus::Ambiguous => report.ambiguous += 1,
                AuthorStatus::NoAuthor => {}
            }
        }
        report.unresolved_authors = unresolved.into_values().collect();
        report.unresolved_authors.sort();
        for line in &report.unresolved_authors {
            tracing::warn!("{line}");
        }

        if self.config.strict {
            report
                .strict_violations
                .extend(report.unresolved_authors.iter().cloned());
            if report.strict_failed() {
                return Ok(report);
            }
        }

        let plan = plan_authors(&self.config, &resolved_books)?;
        let apply_report = apply(
            &plan,
            ApplyOptions {
                dry_run: self.config.dry_run,
            },
        )?;
        for warning in &apply_report.warnings {
            tracing::warn!("{warning}");
        }
        report
            .warnings
            .extend(apply_report.warnings.iter().cloned());
        report.apply = Some(apply_report);

        Ok(report)
    }
}

fn status_rank(status: AuthorStatus) -> u8 {
    match status {
        AuthorStatus::Matched | AuthorStatus::NoAuthor => 0,
        AuthorStatus::Fallback => 1,
        AuthorStatus::Ambiguous => 2,
    }
}

fn status_label(status: AuthorStatus) -> &'static str {
    match status {
        AuthorStatus::Matched => "matched",
        AuthorStatus::Fallback => "fallback",
        AuthorStatus::Ambiguous => "ambiguous",
        AuthorStatus::NoAuthor => "no author",
    }
}

fn default_cache_path() -> Option<PathBuf> {
    cache_path_from(
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn cache_path_from(
    xdg_cache: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_cache {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Some(path.join("epubs2dirs/authorities.json"));
        }
    }
    if let Some(home) = home
        && !home.is_empty()
    {
        return Some(PathBuf::from(home).join(".cache/epubs2dirs/authorities.json"));
    }
    Some(PathBuf::from("/var/cache/epubs2dirs/authorities.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn cache_path_prefers_absolute_xdg() {
        assert_eq!(
            cache_path_from(Some(OsStr::new("/x")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/x/epubs2dirs/authorities.json"))
        );
    }

    #[test]
    fn cache_path_ignores_relative_xdg() {
        assert_eq!(
            cache_path_from(Some(OsStr::new("relative")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.cache/epubs2dirs/authorities.json"))
        );
    }

    #[test]
    fn cache_path_falls_back_to_var() {
        assert_eq!(
            cache_path_from(None, None),
            Some(PathBuf::from("/var/cache/epubs2dirs/authorities.json"))
        );
    }
}

# epubs2dirs — Design & Implementation Plan

Status: implemented v0.1

Date: 2026-11-13

Target: v0.1.0

Implementation note: the delivered matcher also uses LC's `usage=true`
contribution counts as a conservative tie-breaker, and filters personal-name
records that carry a title suffix. Those refinements are documented below.

## 1. Summary

`epubs2dirs` scans an existing EPUB, PDF, and DJVU library recursively and
creates navigable `By Author` directories containing symlinks to the original
files. Author directories are normalized against the Library of Congress Name
Authority File.

The first version is deliberately a batch tool. It is structured so that genre
grouping and a long-running `watch` mode can be added without reworking the
scan, grouping, or symlink layers.

`dir2opds` remains the OPDS server. `epubs2dirs` only adds an alternate view of
the same files; it does not move, copy, or rewrite the library.

## 2. Goals and non-goals

### Goals

- Recursively find EPUB, PDF, and DJVU files under a configurable library root.
- Read author metadata from EPUB 2/3, PDF Info dictionaries, and DJVU metadata.
- Normalize authors with the LC Name Authority File, using a local cache.
- Create `By Author/<author>/<book>` symlink trees.
- Be idempotent: rerunning reconciles links rather than duplicating them.
- Never delete or overwrite unmanaged files.
- Fail before modifying the tree when author lookup cannot complete.
- Keep modules small and independent enough for future genre and watch support.

### Non-goals for v0.1

- Genre symlink trees. The grouping/apply seam is prepared, but no genre logic
  ships yet.
- `watch` / inotify daemon mode.
- Rewriting, copying, or moving book files.
- Reading or indexing book contents beyond embedded metadata.
- A database or a persistent manifest of every link. The output tree itself is
  the state, protected by a marker file.
- Windows-first behavior. The design is Unix-first; Windows symlink support can
  be added later.
- Offline authority operation or bulk LC data ingestion in v0.1.

## 3. Locked decisions

| Decision | Choice |
| --- | --- |
| EPUB parser | `rbook` 0.7, `default-features = false`, `prelude` |
| PDF parser | `lopdf` 0.47, Info dictionary metadata |
| DJVU parser | `djvu-rs` 0.46, pure Rust |
| LC service | Suggest Service 2.0 (`/authorities/names/suggest2`) |
| Config format | TOML, via `serde` + `toml` |
| Config/args model | one resolved `Config` struct |
| Author directory style | configurable; default omits LC date qualifiers |
| Unmatched/ambiguous author | fall back to `file_as`, else raw name; warn |
| Tree layout | flat per author: `By Author/<heading>/<filename>` |
| Multiple authors | one symlink under each eligible author |
| Existing unmanaged output | refuse unless empty or marked |
| Cross-filesystem check | **not performed**; symlinks work across mounts |
| V0.1 extras | authority cache, `--dry-run`, `--strict` |
| Symlink targets | relative |
| Unknown author bucket | `Unknown Author` |

## 4. How it works

Two phases, with resolution fully completed before any filesystem mutation:

```text
CLI + config file
       |
       v
  Config::load
       |
       v
  scan library  ->  SourceBook[]
       |
       v
  read book metadata  ->  Book[]
       |
       v
  resolve authors (LC + cache)  ->  ResolvedBook[]
       |
       v
  build GroupPlan  ->  desired link map
       |
       v
  apply (or dry-run)  ->  symlink tree
```

The two-phase boundary is important:

- Non-dry runs acquire an advisory lock for the source/output pair before
  scanning, so overlapping cron/manual runs cannot prune each other.
- Ownership/path validation runs before scanning or network work.
- A network failure during author resolution aborts the run **before** the
  output tree is touched.
- `--strict` validates metadata and author resolutions before apply; if there
  are violations, nothing is written.
- Incomplete scans require `--allow-partial`; zero-book scans refuse to prune a
  managed tree unless `--allow-empty` is set.
- `apply` performs a preflight pass for ownership and path conflicts before it
  creates or removes anything.
- Dry runs do not acquire the output lock, create the cache directory, or flush
  the cache.

## 5. Project and module structure

```text
epubs2dirs/
  Cargo.toml
  Cargo.lock
  flake.nix
  flake.lock
  nix/
    package.nix          shared Rust package derivation
    module.nix           NixOS module and systemd service/timer
  README.md
  DESIGN.md
  src/
    main.rs              binary entry point; logging, exit codes
    lib.rs               public module tree and re-exports
    cli.rs               clap argument definitions
    config.rs            file config + CLI merge into one Config
    scan.rs              recursive book discovery
    metadata.rs          EPUB/PDF/DJVU metadata extraction
    authority/
      mod.rs             AuthorityResolver, Resolution, resolved-author types
      loc.rs             id.loc.gov client + query strategy
      name.rs            private name normalization/matching helpers
      cache.rs           private JSON cache implementation
    group.rs             grouping plans; author grouping for v0.1
    apply.rs             marker, symlink diff/create/replace/prune
    engine.rs            orchestrates the two-phase run
    report.rs            human-readable summary rendering
    fsutil.rs            private path/name/symlink helpers
  tests/
    common/mod.rs        generated EPUB 2/3 fixtures for tests
    integration.rs       end-to-end engine/apply tests with a fake resolver
```

`fsutil` and `authority::cache` are private modules. Everything listed in the
public API section below is `pub`.

## 6. Public API

The signatures below are the intended public surface. Private helpers are
omitted by design.

### 6.1 `lib.rs`

```rust
pub mod apply;
pub mod authority;
pub mod cli;
pub mod config;
pub mod engine;
pub mod group;
pub mod metadata;
pub mod report;
pub mod scan;

pub use config::{AuthorDirStyle, Config};
pub use engine::{Engine, RunReport};
```

### 6.2 `cli.rs`

```rust
use std::path::PathBuf;
use clap::Parser;
use crate::config::AuthorDirStyle;

#[derive(Debug, Parser)]
#[command(name = "epubs2dirs", version, about)]
pub struct Cli {
    /// TOML configuration file. Defaults to /etc/epubs2dirs/config.toml.
    #[arg(long, env = "EPUBS2DIRS_CONFIG", value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Library root. Overrides the config file.
    #[arg(long, value_name = "PATH")]
    pub root: Option<PathBuf>,

    /// By Author output directory. Relative paths resolve under root.
    #[arg(long = "by-author", value_name = "PATH")]
    pub by_author: Option<PathBuf>,

    /// How LC headings are rendered as directory names.
    #[arg(long = "author-dir-style", value_enum)]
    pub author_dir_style: Option<AuthorDirStyle>,

    /// Preview actions without modifying the filesystem.
    #[arg(long)]
    pub dry_run: bool,

    /// Fail if any EPUB cannot be read or any author is unresolved/ambiguous.
    #[arg(long)]
    pub strict: bool,

    /// Increase log verbosity: -v = debug, -vv = trace.
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,
}
```

`EPUBS2DIRS_CONFIG` is handled by clap's `env` feature, so precedence is
`--config` > environment > built-in default.

### 6.3 `config.rs`

```rust
use std::path::PathBuf;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use crate::cli::Cli;

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq,
    Deserialize, Serialize, ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum AuthorDirStyle {
    /// Strip trailing LC date qualifiers, e.g. "Twain, Mark".
    #[default]
    HeadingNoDates,
    /// Keep the full LC heading, e.g. "Twain, Mark, 1835-1910".
    Heading,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub by_author: PathBuf,
    pub author_dir_style: AuthorDirStyle,
    pub dry_run: bool,
    pub strict: bool,
    pub allow_empty: bool,
    pub allow_partial: bool,
}

impl Config {
    /// Load the config file (if any), merge CLI overrides, resolve paths,
    /// and validate the result.
    pub fn load(cli: Cli) -> anyhow::Result<Self>;

    /// Every managed output root that scanning must exclude.
    /// v0.1 returns `by_author`; future genre roots join this list.
    pub fn managed_roots(&self) -> Vec<PathBuf>;
}
```

`Config` is the only settings object passed to the engine. No partially merged
settings type escapes `Config::load`.

### 6.4 `scan.rs`

```rust
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SourceBook {
    /// Absolute path to a regular supported book file.
    pub path: PathBuf,
    /// Path relative to the library root; used for ordering and reports.
    pub relative_path: PathBuf,
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub books: Vec<SourceBook>,
    pub warnings: Vec<String>,
    /// True when an entry was unreadable, a per-file operation failed, or a
    /// symlinked book/directory was deliberately skipped.
    pub incomplete: bool,
}

/// Recursively scan `root`, excluding every path in `excludes`.
/// Paths outside `root` are ignored with a warning.
pub fn scan(root: &Path, excludes: &[PathBuf]) -> anyhow::Result<ScanReport>;
```

### 6.5 `metadata.rs`

```rust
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

/// Read metadata from a supported book. `Ok(None)` means skip it.
pub fn read_book(source: &SourceBook) -> anyhow::Result<Option<Book>>;
```

### 6.6 `authority/mod.rs`

```rust
use crate::metadata::{Author, Book};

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
) -> anyhow::Result<ResolvedBook>;

/// `file_as` if present and non-empty, else the raw author name.
pub fn fallback_heading(author: &Author) -> String;
```

### 6.7 `authority/loc.rs`

```rust
use std::path::PathBuf;
use crate::authority::{AuthorityResolver, Resolution};
use crate::metadata::Author;

pub struct LocResolver {
    // private cache, HTTP client, rate limiter, and in-memory match table
}

impl LocResolver {
    /// `None` uses an in-memory cache only.
    pub fn new(cache_path: Option<PathBuf>) -> anyhow::Result<Self>;
}

impl AuthorityResolver for LocResolver {
    fn resolve(&mut self, author: &Author) -> anyhow::Result<Resolution>;
    fn flush(&mut self) -> anyhow::Result<()>;
}
```

### 6.8 `group.rs`

```rust
use std::collections::BTreeMap;
use std::path::PathBuf;
use crate::authority::ResolvedBook;
use crate::config::{AuthorDirStyle, Config};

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
    pub fn new(source_root: PathBuf, root: PathBuf) -> Self;

    /// Returns the previous target if this link path was already present.
    pub fn insert(&mut self, link_path: PathBuf, target: PathBuf) -> Option<PathBuf>;
}

/// Build the author view. Handles sanitization, date-style rendering,
/// multiple authors, Unknown Author, and filename collisions.
pub fn plan_authors(
    config: &Config,
    books: &[ResolvedBook],
) -> anyhow::Result<GroupPlan>;

/// Render one LC heading (or fallback heading) as a safe directory name.
/// Applies the date style and filesystem sanitization.
pub fn author_dir_name(heading: &str, style: AuthorDirStyle) -> String;
```

### 6.9 `apply.rs`

```rust
use crate::group::GroupPlan;

#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyOptions {
    pub dry_run: bool,
}

#[derive(Debug, Default)]
pub struct ApplyReport {
    pub created: usize,
    pub replaced: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub created_dirs: usize,
    pub removed_dirs: usize,
    pub warnings: Vec<String>,
}

/// Validate ownership, preflight path conflicts, then reconcile the tree.
/// With `dry_run`, compute the same report without writing anything.
pub fn apply(
    plan: &GroupPlan,
    options: ApplyOptions,
) -> anyhow::Result<ApplyReport>;

/// Read-only ownership/path validation. `Engine` calls this before scanning.
pub fn validate(plan: &GroupPlan) -> anyhow::Result<()>;

/// Advisory lock held by `Engine` for the duration of a non-dry run.
#[derive(Debug)]
pub struct RunLock {
    // private file handle
}

pub fn acquire_lock(source_root: &Path, output_root: &Path) -> anyhow::Result<RunLock>;
```

### 6.10 `engine.rs`

```rust
use crate::apply::ApplyReport;
use crate::authority::AuthorityResolver;
use crate::config::Config;

#[derive(Debug, Default)]
pub struct RunReport {
    pub scanned: usize,
    pub books: usize,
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
    pub fn strict_failed(&self) -> bool;
}

pub struct Engine {
    // private Config and Box<dyn AuthorityResolver>
}

impl Engine {
    /// Test/embedding constructor with an injected resolver.
    pub fn new(config: Config, resolver: Box<dyn AuthorityResolver>) -> Self;

    /// Production constructor: builds LocResolver with the default cache path.
    pub fn from_config(config: Config) -> anyhow::Result<Self>;

    /// Run one scan/resolve/apply cycle. Intended to be callable repeatedly
    /// by a future watch loop.
    pub fn run_once(&mut self) -> anyhow::Result<RunReport>;
}
```

### 6.11 `report.rs`

```rust
use crate::engine::RunReport;

/// Render the human-readable summary printed after a run.
pub fn render_summary(report: &RunReport) -> String;
```

## 7. Configuration and CLI

### 7.1 Precedence

```text
CLI flags  >  config file  >  built-in defaults
```

The config-file path itself follows:

```text
--config  >  EPUBS2DIRS_CONFIG  >  /etc/epubs2dirs/config.toml
```

If an explicitly requested config file is missing, that is an error. If the
built-in `/etc/epubs2dirs/config.toml` is absent, the run continues with
defaults; `root` must then come from the CLI.

For v0.1 the config file is intentionally system-level. `XDG_CONFIG_HOME` is
not consulted: this tool is usually run as a service alongside `dir2opds`, and
`/etc` is the predictable system location. `EPUBS2DIRS_CONFIG` and `--config`
already cover user/project overrides. A per-user `$XDG_CONFIG_HOME` lookup can
be added later as a separate precedence layer if manual per-user runs become a
use case.

### 7.2 TOML schema

```toml
# /etc/epubs2dirs/config.toml
root = "/srv/books"

# Relative paths resolve under root.
by_author = "By Author"

# "heading-no-dates" (default) or "heading"
author_dir_style = "heading-no-dates"
```

Unknown keys are rejected so typos do not silently change behavior.

### 7.3 Merge and resolution rules

| Setting | CLI | Config file | Default |
| --- | --- | --- | --- |
| config path | `--config` | `EPUBS2DIRS_CONFIG` | `/etc/epubs2dirs/config.toml` |
| root | `--root` | `root` | required |
| by-author root | `--by-author` | `by_author` | `<root>/By Author` |
| author dir style | `--author-dir-style` | `author_dir_style` | `heading-no-dates` |
| dry run | `--dry-run` | — | `false` |
| strict | `--strict` | — | `false` |
| allow empty | `--allow-empty` | — | `false` |
| allow partial | `--allow-partial` | — | `false` |

Path resolution:

- Empty `root`/`by_author` values are rejected.
- `root` and `by_author` must be valid UTF-8 because the managed marker stores
  them as JSON strings.
- A relative `root` from the CLI resolves against the current directory.
- A relative `root` from the config file resolves against the config file's
  directory.
- A relative `by_author`, from either source, resolves against `root`.
- Path resolution preserves `..` until the OS resolves symlink components;
  `fs::canonicalize` then normalizes existing paths. Missing output
  components are appended to the canonical nearest existing ancestor.
- The resolved `root` is canonicalized and must exist and be a directory.
- `by_author` is normalized to an absolute path. If it exists, it is
  canonicalized; if not, its nearest existing ancestor is canonicalized and the
  remaining components are appended.
- `by_author` may be inside or outside `root`. It must not equal `root` or be
  an ancestor of `root`; that is rejected as unsafe.
- No filesystem-device check is performed. Symlinks work across mounts. If a
  future hardlink mode is added, it will need its own device check.
- If `by_author` is outside `root`, log a warning: `dir2opds` canonicalizes
  symlink targets and enforces its trusted root, so both the generated tree and
  the source files should live under the same `dir2opds` root.

`Config::load` returns the fully merged, resolved, validated `Config`. The
engine never sees `Option<PathBuf>` fields or an unresolved config file.

### 7.4 Construction sketch

`FileConfig` is a private serde struct with optional fields. The merge is
conceptually:

```rust
// Private helper types and error contexts omitted.
let file: FileConfig = load_file(cli.config.as_deref())?;

let root = cli
    .root
    .or(file.root)
    .context("root is required (--root or config file)")?;
let root = canonicalize_root(root, config_dir)?;

let by_author = cli
    .by_author
    .or(file.by_author)
    .map(|path| resolve_under(&root, path))
    .unwrap_or_else(|| root.join("By Author"));

let author_dir_style = cli
    .author_dir_style
    .or(file.author_dir_style)
    .unwrap_or_default();

let config = Config {
    root,
    by_author,
    author_dir_style,
    dry_run: cli.dry_run,
    strict: cli.strict,
    allow_empty: cli.allow_empty,
    allow_partial: cli.allow_partial,
};

validate_paths(&config)?;
Ok(config)
```

`FileConfig` itself is never exposed or passed to the engine.

## 8. Scanning

`scan(root, excludes)`:

- Canonicalizes `root` first, so relative roots and canonical exclusions line
  up consistently.
- Uses `walkdir` with `follow_links(false)`.
- Includes only regular files whose extension is `.epub`, `.pdf`, `.djvu`, or
  `.djv` (case-insensitive).
- Skips symlinks entirely. This is deliberate:
  - It prevents re-ingesting our own generated symlink tree if `By Author`
    moves or the exclusion path is stale.
  - It prevents symlink loops and surprises from libraries that use symlinked
    source files.
- Symlinked supported book files and symlinked directories are reported as
  warnings and set `ScanReport.incomplete`. They are not followed.
- Skips hidden files and hidden directories (names beginning with `.`) except
  the root itself. This avoids `.calibre`, our marker, and similar metadata.
- Excludes every path in `excludes` that is inside `root`. The engine passes
  all managed output roots: v0.1 has only `by_author`, but genre roots will
  join the same slice. An exclusion outside the root or equal to the root is
  ignored with a warning.
- Walk failures and per-file canonicalization failures produce warnings and
  set `incomplete`; the root itself remains fatal.
- The slice is deliberately chosen over a single `exclude` path: adding a
  second managed tree (`By Genre`) must not require changing the scanner or
  every caller.
- The engine refuses apply when `incomplete` unless `--allow-partial` is set.
  A complete scan that finds zero supported books refuses to prune an existing
  managed tree unless `--allow-empty` is set.
- Records per-entry walk errors as warnings and continues. Failure to read the
  root itself is fatal.
- Sorts books by `relative_path` so output and collision suffixes are
  deterministic.
- Deduplicates by absolute source path.

`SourceBook.relative_path` is retained for reporting and deterministic
collision handling; the symlink target is always the absolute `path`.

## 9. Metadata extraction

`read_book` dispatches by file extension:

- `.epub` uses `rbook`:
  ```rust
  rbook::Epub::options()
      .skip_toc(true)
      .open(&source.path)?
  ```
- `.pdf` uses `lopdf::Document::load_metadata`, which reads the Info dictionary
  without loading the whole document.
- `.djvu`/`.djv` uses `djvu_rs::DjVuDocument::parse` followed by
  `document.metadata()`, which reads `ANTa`/`ANTz` metadata and legacy
  `METa`/`METz` chunks.

For every format:

- `title` is the embedded title when present.
- `subjects` comes from embedded subject/tag/keyword fields and is retained for
  future genre grouping. It is not used in v0.1.
- Authors are deduplicated after whitespace normalization.
- PDF and DJVU author strings are split on `;`, ` & `, ` and `, and a
  conservative `Last, First` comma rule so multi-author metadata produces one
  symlink per author.

EPUB author eligibility is unchanged:

1. Include `dc:creator` entries whose main role is `aut`/`author` or whose role
   is absent.
2. Exclude explicit non-author roles such as `edt`, `trl`, `ill`, `nrt`, `pht`.
3. If no eligible `dc:creator` exists, consider only `dc:contributor` entries
   with role `aut`/`author`. An unroled contributor is not treated as an
   author.
4. If still nothing, leave `authors` empty. The resolver turns that into the
   `Unknown Author` bucket.

`Author.roles` is retained for diagnostics. Within a book, deduplication checks
both normalized names and `file_as` values crosswise, so `Mark Twain` with and
without `file_as = "Twain, Mark"` is one author.

If `read_book` returns no title and no authors, the engine skips the file and
records a warning. If it fails (corrupt file, malformed metadata, permission
error), the engine:

- logs a warning and records a metadata error;
- for EPUBs, creates an `Unknown Author` book entry so the file is still
  reachable through the generated view;
- for PDFs and DJVUs, skips the file rather than inventing an author;
- fails the run in `--strict` mode before apply.

## 10. Author normalization

### 10.1 LC endpoint

```text
GET https://id.loc.gov/authorities/names/suggest2
    ?q=<url-encoded query>
    &searchtype=leftanchored|keyword
    &count=50
    &usage=true
```

Documentation: <https://id.loc.gov/views/pages/swagger-api-docs/>  
Relevant spec: `suggest-service-2.json`

The response is a JSON object whose `hits` array contains:

- `aLabel` — authorized heading, e.g. `Twain, Mark, 1835-1910`
- `uri` — authority URI, e.g. `http://id.loc.gov/authorities/names/n79021164`
- `more.rdftypes` — e.g. `["PersonalName", "SimpleType", "Name", "Authority"]`
- `contributions` — usage count, used only as a tie-breaker

`NameTitle`/`Title` results are excluded. Candidates must include a recognized
name type: `PersonalName`, `CorporateName`, `ConferenceName`, `FamilyName`, or
`Geographic`.

### 10.2 Query strategy

Queries are attempted in order, stopping early on a unique exact match:

1. `file_as` with `searchtype=leftanchored`.
2. Raw display name with `searchtype=keyword`.
3. A local inverted form of the display name with `searchtype=leftanchored`.
4. The inverted form with diacritics stripped, if different.
5. The inverted form with compact initials expanded (`CJ` → `C. J.`), if
   different.
6. The raw name with compact initials expanded, if different.

The last three variants handle real-world metadata such as `Stanislaw Lem`
(where the keyword query needs the diacritic or an inverted left-anchored
query) and `CJ Cherryh` (where `Cherryh, C. J.` is the useful query).

The local inversion is only a query heuristic. It is **not** used as the
fallback directory name.

Keyword search is important: it finds inverted LC headings from natural-order
EPUB names, including names with particles:

- `Mark Twain` → `Twain, Mark, 1835-1910`
- `Ursula K. Le Guin` → `Le Guin, Ursula K., 1929-2018`
- `United States Department of Agriculture` →
  `United States. Department of Agriculture`

`file_as` remains the first choice because it is usually already an LC-style
inverted heading and produces a precise left-anchored match.

### 10.3 Matching rules

Normalization for comparison only (display headings are preserved):

- Unicode NFKD, remove combining marks and transliterate non-decomposing
  letters such as `ł` → `l`, then lowercase.
- Tokenize on non-alphanumeric characters and group consecutive single-letter
  initials, so `J. R. R.` → `jrr`, `C. J.` → `cj`, and `P. A. M.` → `pam`.
- Compare token multisets rather than ordered strings. This handles both
  natural-order EPUB names and inverted LC headings:
  `Isaac Asimov` ≡ `Asimov, Isaac`; `Ursula K. Le Guin` ≡
  `Le Guin, Ursula K.`.
- Apply particle-aware split/join normalization, so `LeGuin` ≡ `Le Guin`,
  `DeLaCruz` ≡ `de la Cruz`, and `McDonald` ≡ `Mc Donald`.
- Strip trailing date qualifiers from both the input and candidate:
  - `Twain, Mark, 1835-1910` → `Twain, Mark`
  - `King, Martin Luther, Jr., 1929-1968` →
    `King, Martin Luther, Jr.`
  - `Clemens, Samuel, approximately 1770-1805` →
    `Clemens, Samuel`
  - `Smith, John, 1950-` → `Smith, John`
- Strip common honorifics (`Dr.`, `Mr.`, `Mrs.`, `Ms.`, `Prof.`, etc.) from
  both input and candidate text. This keeps `Dr. Seuss` aligned with
  `Seuss, Dr.` and prevents `D. R. Smith` from degrading to a surname-only
  match.
- Treat a trailing parenthetical as a full-name expansion only for personal
  names, and only when its word initials match the candidate's given-name
  initials:
  - `Tolkien, J. R. R. (John Ronald Reuel)` → `JRR` = `JRR`, expansion;
  - `Shankar, R. (Ramamurti)` → `R` = `R`, expansion;
  - `Doe, J. (Spirit)` → `J` ≠ `S`, qualifier;
  - `Democratic Party (Concord, N.H.)` is corporate, so always a qualifier.
- A qualifier does not match unless the input includes the same qualifier.
- Exclude `NameTitle`/`Title` records, and exclude **personal-name** records
  whose label has a date followed by a title suffix
  (`..., 1892-1973. Return of the king`). Corporate/geographic records are not
  subjected to this heuristic.
- Parse dates with Unicode dashes, spaced ranges, three-digit years, century
  forms (`active 19th century`), and BC/BCE/AD/CE markers.

Selection:

1. An **exact token-multiset match** is strong. If there is exactly one, accept
   it (after date filtering when the input carries dates).
2. If several exact matches share the base, use LC `contributions` as a
   conservative tie-breaker: accept the top candidate only when it has at least
   20 contributions and at least 10× the runner-up. This resolves names like
   Douglas Adams and Stephen King without guessing among ordinary namesakes.
3. A personal-name candidate whose tokens are a strict superset of the input is
   a **partial** match, but only when the surname tokens also match. This lets
   `Clemens, Samuel` see `Clemens, Samuel Langhorne` without treating
   `Crichton-Stuart, Michael` as a middle-name variant of `Michael Crichton`.
4. If one exact match conflicts with a partial match, accept the exact one only
   when its usage count is at least 20 and at least 10× the partial match;
   otherwise return `Ambiguous`.
5. If actual years are present in the input, undated candidates are not
   considered date-compatible; both exact and partial candidates are filtered
   by date. A date qualifier with no years (e.g. `active 19th century`) does not
   constrain the year comparison.
6. Otherwise return `Ambiguous`; do not guess.
7. If no candidate matches, return `NotFound`.

Input matching is attempted for both `file_as` and the raw display name, so a
dirty `file_as` such as `Twain, Mark (Author)` does not prevent the clean raw
name from matching.

This intentionally favors falling back over assigning a book to the wrong
person. Common names such as `Smith, John` will often be ambiguous, which is the
correct outcome. Usage tie-breaking only applies when one candidate is
overwhelmingly more established than the alternatives.

### 10.4 Fallback behavior

`fallback_heading` is deliberately simple:

- `file_as` if present and non-empty;
- otherwise the raw embedded author name;
- otherwise `Unknown Author`.

No local inversion is used for the fallback directory name. A wrong local
inversion (`Le Guin, Ursula K. Le`) is worse than leaving the readable raw name.

`resolve_book` maps the resolver result to `AuthorStatus`:

| LC result | Status | Heading |
| --- | --- | --- |
| unique exact match | `Matched` | LC `aLabel` |
| multiple exact matches | `Ambiguous` | fallback heading |
| no candidate | `Fallback` | fallback heading |
| no eligible author | `NoAuthor` | `Unknown Author` |

Normal mode logs ambiguous/fallback authors and lists them in the run summary.
`--strict` records them as violations and aborts before apply.

### 10.5 Cache and HTTP behavior

The cache exists to keep a large scan practical and to avoid hammering
`id.loc.gov`.

- Default cache file:
  1. `$XDG_CACHE_HOME/epubs2dirs/authorities.json` when `XDG_CACHE_HOME` is
     set to an absolute path
  2. `$HOME/.cache/epubs2dirs/authorities.json` when `HOME` is set
  3. `/var/cache/epubs2dirs/authorities.json` when neither is available
     (typically a system service)
  4. in-memory only otherwise, or if the selected directory cannot be
     created/written

  XDG does **not** itself fall back to `/var/cache` when `HOME` is unset; that
  is an explicit system-service fallback in this tool. Relative
  `XDG_CACHE_HOME` values are ignored per the XDG spec. If the selected
  directory cannot be created or written, log a warning and use an in-memory
  cache for the run rather than silently switching to a system-wide cache.
- Requests include `usage=true`; `contributions` is stored as the tie-breaker.
- Stores suggested hits, not final decisions:
  - key: `names|<searchtype>|<count>|<query>`
  - value: `fetched_at` plus `heading`, `uri`, `types`, and `contributions` for
    each hit.
- Positive and negative results are cached. A response must contain both `q`
  and `hits`; otherwise it is treated as malformed, retried, and not cached.
- TTL: 30 days. Stale entries are refetched.
- Cache writes are atomic (`tempfile` in the same directory + `persist`). The
  cache directory is created lazily only on flush. A corrupt or unwritable
  cache logs a warning and does not fail the run.
- The cache is flushed after the resolution phase, including on a resolution
  error, so successfully fetched entries are not lost. Dry runs never flush.
- HTTP:
  - descriptive `User-Agent: epubs2dirs/<version>`
  - connect timeout 10 s, overall timeout 20 s
  - at most 5 requests/second, sequential
  - 3 attempts on connection errors, 429, and 5xx
  - waits of 1 s / 2 s between attempts; `Retry-After` integer seconds are
    honored up to 30 s
  - 200 responses with a body-read or JSON/schema failure are retried
- A network/HTTP failure is fatal for the run and occurs before apply, so the
  existing output tree is left untouched.
- There is no `--offline` or `--refresh-authorities` flag in v0.1. The TTL and
  the cache file are the refresh mechanism.

LC bulk data is not used: the full name authority MADS/RDF dump is about
4.6 GB compressed, with weekly delta files. A future offline index could use
those, but it is out of scope.

### 10.6 Worked examples

| EPUB author | Query that matches | LC heading | Result |
| --- | --- | --- | --- |
| `Mark Twain` (`file_as = Twain, Mark`) | `Twain, Mark` left-anchored | `Twain, Mark, 1835-1910` | matched |
| `Isaac Asimov` | `Isaac Asimov` keyword | `Asimov, Isaac, 1920-1992` | matched |
| `Ursula K. Le Guin` | raw keyword | `Le Guin, Ursula K., 1929-2018` | matched |
| `J. R. R. Tolkien` | raw keyword, full-name expansion | `Tolkien, J. R. R. (John Ronald Reuel), 1892-1973` | matched |
| `United States Department of Agriculture` | raw keyword | `United States. Department of Agriculture` | matched |
| `Douglas Adams` | inverted/keyword | `Adams, Douglas, 1952-2001` | matched via usage |
| `Stephen King` | inverted/keyword | `King, Stephen, 1947-` | matched via usage |
| `Erikson, Steven` | keyword/left-anchored | `Erikson, Steven` | exact wins over a low-usage partial match |
| `Vincent van Gogh` (no dates) | keyword/left-anchored | famous `Gogh, Vincent van, 1853-1890` | matched via usage |
| `Clemens, Samuel` | left-anchored | two different Clemens | ambiguous → fallback |
| `Smith, John` | left-anchored | many different people | ambiguous → fallback |
| no author metadata | — | — | `Unknown Author` |

## 11. Grouping and layout

### 11.1 Author directory names

`AuthorDirStyle` controls LC date rendering:

- `HeadingNoDates` (default):
  - `Twain, Mark, 1835-1910` → `Twain, Mark`
  - `King, Martin Luther, Jr., 1929-1968` →
    `King, Martin Luther, Jr.`
- `Heading`:
  - keep the full `aLabel`, including dates.

Fallback headings use `file_as` or the raw name and are then passed through the
same date-style and sanitization functions.

Sanitization:

- Replace `/` and `\` with `-`.
- Replace NUL/control characters with spaces.
- Trim leading whitespace/dots and trailing whitespace. Keep trailing periods:
  they are part of LC initials (`Cherryh, C. J.`). On Windows, a trailing
  period is replaced with `_`.
- Collapse repeated whitespace.
- Limit to 200 bytes; truncate at a UTF-8 boundary and append a `~` plus
  16-hex FNV-1a suffix if needed.
- Reject empty results by using `Unknown Author`.
- Append `_` to Windows-reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`,
  etc.) even on Unix, so a library tree remains portable.

### 11.2 Collisions

Author directory collisions:

- Group by LC URI first when available. Different variants of the same person
  merge into one directory.
- If two **different** LC URIs produce the same `HeadingNoDates` name, use the
  full `Heading` (with dates) for all colliding entries. This avoids merging
  different people.
- If headings still collide after sanitization, append a `~` plus 16-hex
  FNV-1a suffix to **every** member of the collision group. The base is
  truncated as needed so the final directory stays within 200 bytes.
- Two unmatched authors with the same fallback name merge. They cannot be
  disambiguated without authority data.

Book filename collisions within one author directory:

- Keep the source filename.
- If two different source files have the same filename, append ` (2)`, ` (3)`,
  etc. before the extension, assigned by sorted source relative path.
- Filename collision keys are case-folded and NFKC-normalized, so
  `Book.epub` and `book.epub` collide on macOS/Windows even on a Linux
  planning run.
- Deduplicate identical source paths first, so the same book does not get a
  suffix against itself.

### 11.3 Multiple authors and unknown authors

- A book with N eligible authors produces N symlinks, one in each author
  directory.
- If two authors resolve to the same directory, the book is linked once there.
- A book with no eligible authors goes under `Unknown Author`.
- An unreadable/corrupt EPUB goes under `Unknown Author` and is reported as a
  metadata error. PDF/DJVU files with no metadata or a parse error are skipped
  instead of inventing an author.
- `Unknown Author` is a normal author directory; there is no special LC lookup.

### 11.4 Example tree

With the default no-dates style:

```text
/srv/books/
  original/
    asimov/
      Foundation.epub
    twain/
      Tom Sawyer.epub
    anthologies/
      Coauthored.epub
  By Author/
    .epubs2dirs.json
    Asimov, Isaac/
      Foundation.epub -> ../../original/asimov/Foundation.epub
    Twain, Mark/
      Tom Sawyer.epub -> ../../original/twain/Tom Sawyer.epub
    Unknown Author/
      broken.epub -> ../../original/broken.epub
```

The generated tree is a flat two-level view: `By Author/<author>/<file>`.
Source directory structure is not reproduced.

## 12. Applying symlinks

### 12.1 Managed-directory marker

`By Author` is marked as managed by:

```text
By Author/.epubs2dirs.json
```

Marker contents:

```json
{
  "version": 1,
  "source_root": "/srv/books",
  "by_author": "/srv/books/By Author",
  "tool_version": "0.1.0"
}
```

Rules:

- If the output root does not exist: create it, write the marker, then populate.
- If it exists and is empty: create the marker.
- If it exists, is non-empty, and has no marker: **refuse to modify it**. The
  user must move it aside or choose a different `by_author`.
- If the marker exists but is unreadable, corrupt, has an unsupported version,
  or records a different `source_root`/`by_author`: fail loudly.
- Marker writes use a unique `tempfile` with the prefix
  `.epubs2dirs.json.tmp-`, `sync_all`, and `persist_noclobber`.
  Startup treats a root containing only such stale temp files as empty and
  cleans them before writing the marker.
- The marker is hidden and is ignored by `dir2opds` with its default
  `-hide-dot-files=true`.

There is no separate manifest. The symlink tree is the state. `apply` walks the
managed root and reconciles it against the desired link map.

Once the marker is present, every symlink under the managed root is considered
owned by `epubs2dirs` and may be pruned if it is not in the desired plan.
Regular files and non-empty directories are never removed.

### 12.2 Apply algorithm

1. **Preflight**
   - Validate the marker/ownership rules and normalize/reject `..` components
     in plan paths. Targets must remain inside `source_root`.
   - For every desired link path:
     - if it is a directory or regular file, error;
     - if its parent is a symlink or regular file, error;
     - if it is an existing symlink, it may be replaced.
   - Abort before any mutation if a hard conflict is found.
2. **Create/replace links**
   - Create missing parent directories as real directories.
   - Compute a relative target with `pathdiff` from the link's parent to the
     absolute source file.
   - If the link is missing, create it.
   - If it exists with the exact expected relative target, leave it
     (`unchanged`). A correct absolute symlink is replaced to enforce relative
     targets.
   - If it points elsewhere, create a uniquely named temporary symlink in the
     same directory and rename it over the old link (`replaced`). Temporary
     names use a time/PID/counter nonce; existing files are never removed just
     to make room.
3. **Prune**
   - Walk the managed root with `follow_links(false)`.
   - Remove symlinks that are not in the desired map (`removed`).
   - Never remove regular files. If a stale author directory contains regular
     content, leave it and add a warning.
   - Remove empty directories bottom-up, excluding the managed root itself
     (`removed_dirs`).
4. **Report**
   - Return counts and warnings.

`--dry-run` performs the same preflight and diff, predicts link and directory
counts, collects regular-file warnings, and writes nothing. It does not create
the root or marker. `Engine` skips the advisory lock and authority-cache flush
for dry runs. The summary labels the counts as planned.

### 12.3 Idempotency and failure behavior

- A repeated run with unchanged inputs produces zero changes.
- A crash mid-apply may leave a partial tree and a marker. The next run
  reconciles it; stale marker temp files are recognized and cleaned.
- A crash between marker-temp creation and rename leaves only a known
  `.epubs2dirs.json.tmp-*` file; the next run treats that as an empty managed
  root and recovers.
- If a source file disappears between scan and apply, the created link will be
  broken. Apply verifies each target after creation and records a warning; the
  next scan will drop the book and prune the link.
- A regular file at a desired link path is a hard error. The tool never
  overwrites or deletes it.
- Symlink creation uses `std::os::unix::fs::symlink`. Windows support would use
  `symlink_file` and require Developer Mode/administrator privileges; it is a
  later portability task.

## 13. `dir2opds` integration notes

Checked against `dubyte/dir2opds`:

- Its directory scan uses `os.ReadDir`; symlinked EPUB files appear as files
  (`entry.IsDir()` is false) and are served.
- A directory containing only symlinked EPUB files is treated as an acquisition
  feed, which is exactly what `By Author/<author>` needs.
- The hidden marker is ignored by default (`-hide-dot-files=true`).
- Its `verifyPath` canonicalizes paths with `filepath.EvalSymlinks` and checks
  the result against the trusted root. Therefore:
  - The default layout (`By Author` inside the library root, targets inside the
    same root) works.
  - If `by_author` is outside the `dir2opds` root, serving the symlinked files
    will likely return 404. `Config::load` warns when `by_author` is outside
    `root`.
  - Pointing `dir2opds` at `By Author` alone is not sufficient if the targets
    live outside it; point it at a common parent instead.

No `dir2opds` changes are required.

## 14. Errors, logging, and exit codes

Error handling is `anyhow` throughout. User-facing errors include context:
the path, author, query, or HTTP status involved.

Logging:

- `tracing` + `tracing-subscriber`.
- Default level: info.
- `-v`: debug; `-vv`: trace.
- `RUST_LOG` can override the filter.
- Progress and warnings are emitted through `tracing` on stderr. The final
  summary goes to stdout and repeats at most 50 warnings.
- Dry-run summaries label link/directory counts as planned.

Exit codes:

| Code | Meaning |
| --- | --- |
| 0 | success, including fallback/ambiguous warnings in normal mode |
| 1 | fatal config/scan/resolve/apply error, or `--strict` violations |
| 2 | clap usage error (clap default) |

`--strict` behavior:

- Any metadata read error, fallback author, or ambiguous author is a strict
  violation.
- An incomplete scan is fatal unless `--allow-partial`; with both
  `--allow-partial` and `--strict`, the run returns `apply = None`.
- A book with no eligible author (`Unknown Author`) is not itself a strict
  violation.
- If violations exist, `Engine::run_once` returns `Ok(RunReport)` with
  `apply = None`; nothing is written.
- `main` prints the summary and exits 1 if `RunReport::strict_failed()`.
- Network/HTTP failures are always fatal, strict or not, and happen before
  apply.

Normal mode:

- Metadata errors become `Unknown Author` books.
- Fallback/ambiguous authors use their fallback headings.
- Incomplete scans require `--allow-partial`.
- A zero-EPUB scan refuses to prune an existing managed tree unless
  `--allow-empty`.
- Apply proceeds; warnings are summarized; exit 0 unless apply itself fails.

## 15. Testing plan

### Unit tests

- `Config::load` precedence:
  - config only, CLI override, default missing config, explicit missing config;
  - required root;
  - relative root from config vs CLI;
  - relative/absolute `by_author`;
  - `by_author == root` and `by_author` ancestor-of-root rejection;
  - author style parsing/serialization;
  - `managed_roots` returns the v0.1 author root.
- Cache path selection (using injected env values, not global env mutation):
  - `XDG_CACHE_HOME`;
  - `HOME/.cache`;
  - `/var/cache` fallback when no home;
  - memory-only when no writable location.
- `scan` exclusion:
  - one managed root;
  - multiple managed roots (simulating `By Author` + `By Genre`);
  - an exclusion outside the library root or equal to the root is ignored
    with a warning;
  - symlinked books/directories and per-file failures set `incomplete`.
- `author_dir_name`:
  - dates stripped for `HeadingNoDates`;
  - dates retained for `Heading`;
  - `Jr.` and `approximately` date cases;
  - punctuation, slash, control chars, long names, empty names;
  - Windows reserved names.
- Author matching, with synthetic candidates modeled on suggest2 responses:
  - Twain (file_as), Asimov (raw keyword), Le Guin (particles),
    Tolkien (full-name expansion), USDA corporate;
  - ambiguous Smith, ambiguous Clemens;
  - usage tie-breaks for Douglas Adams, Stephen King, and Erikson;
  - hyphenated surnames and title-suffixed personal-name records;
  - qualifier-vs-expansion initial matching, including `(Spirit)` and
    corporate/place qualifiers;
  - symmetric honorific handling (`Dr. Seuss`, `D. R. Smith`);
  - en dash/spaced/century/BC date forms;
  - dated inputs rejecting undated candidates;
  - dirty `file_as` falling back to the raw name;
  - no match;
  - query variant ordering and early stop;
  - candidate type filtering (`NameTitle` excluded).
- `fallback_heading` and `resolve_book` status mapping.
- `GroupPlan`:
  - flat layout;
  - multiple authors;
  - unknown author;
  - filename collisions, including case-insensitive collisions;
  - date-style heading collisions;
  - sanitization collisions.
- `apply`:
  - new root + marker;
  - empty existing root;
  - refusal for non-empty unmarked root;
  - marker root mismatch;
  - stale marker-temp recovery;
  - create/replace/unchanged/remove counts;
  - dry-run changes nothing but predicts link/directory counts and warnings;
  - regular-file conflict aborts before mutation;
  - parent-dir/`..` and out-of-root target rejection;
  - absolute symlinks replaced with relative targets;
  - stale empty dirs pruned, non-empty dirs retained;
  - advisory lock rejects a second run;
  - idempotent second run.
- `RunReport::strict_failed`.
- `is_placeholder_name` punctuation/plural handling.

### Integration tests

- Build a temporary library with generated minimal EPUB 2 and EPUB 3 fixtures.
- Build PDF and DJVU metadata fixtures and verify embedded title/author parsing.
- Use `Engine::new` with a fake `AuthorityResolver`.
- Run once and assert the exact symlink tree and relative targets.
- Rerun and assert all links are unchanged.
- Delete a source, rerun, assert the stale link and empty directory are removed.
- Add a source, rerun, assert the new link appears.
- Multiple-author book produces one link per author.
- No-author/corrupt EPUB lands in `Unknown Author`; metadata-poor PDF/DJVU
  entries are skipped.
- `--dry-run` leaves the filesystem untouched and does not flush the cache.
- `--strict` with a fallback author or metadata error produces no tree and
  `strict_failed()`.
- `--strict` with an incomplete scan (and `--allow-partial`) does not apply.
- An empty scan refuses to prune a managed tree unless `--allow-empty`.
- Symlinked source books require `--allow-partial`.
- Contributor role filtering and mixed `file_as`/name deduplication.
- Output inside the library root is excluded from scanning; a real EPUB
  deliberately placed there must not be scanned.
- Multiple managed roots inside the library root are all excluded.
- Unmarked output is rejected before scanning/network work.
- Remove the marker from a populated tree; next run refuses to touch it.

### HTTP/cache tests

- Parse/filter a representative suggest2 JSON payload, including type and
  title-suffix filtering.
- Cache roundtrip and TTL expiry.
- The live `id.loc.gov` path was validated manually against the mounted
  library; CI never depends on the network.

### Platform tests

- Symlink assertions are `#[cfg(unix)]`.
- Windows is not a v0.1 CI target.

### CI commands

```text
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## 16. Implementation order

Each step should land with its unit tests; none of the normal CI steps should
touch the network.

1. **Scaffold**: Cargo project, `lib.rs`/`main.rs`, `Cli`, `Config::load`,
   logging, and config-precedence tests.
2. **Scan + metadata**: `scan`, `metadata`, and minimal generated EPUB 2/3
   fixtures. Verify author/file-as/role extraction with `rbook`.
3. **Authority**: `AuthorityResolver`, `Resolution`, `LocResolver`, cache,
   HTTP retry/rate-limit handling, and recorded suggest2 fixture tests.
4. **Grouping**: `plan_authors`, date-style rendering, sanitization, collision
   handling, Unknown Author, and multiple-author tests.
5. **Apply**: marker/ownership, preflight, relative symlinks, diff/prune,
   dry-run, idempotency, and conflict tests.
6. **Engine/report**: two-phase orchestration, strict behavior, summaries, and
   end-to-end integration tests with a fake resolver.
7. **Polish**: clippy/fmt, docs, error-message review, and a manual run against
   a real library + `dir2opds`.

Genre and watch work starts only after the batch pipeline and its tests are
stable.

## 17. Future work

### 17.1 Genre grouping

The seams already in place:

- `Book.subjects` is populated from embedded metadata.
- `GroupPlan` is independent of how buckets are produced.
- `apply` only needs a `GroupPlan`; it does not know about authors.
- `Config` can add `by_genre: Option<PathBuf>` later; `Config::managed_roots`
  will return both roots, and `scan` already accepts a slice of exclusions.

Likely implementation:

- Add `authority::genre` with a genre resolver:
  - LC `genreForms` Suggest 2.0 (`/authorities/genreForms/suggest2`,
    `rdftype=GenreForm`), and/or
  - a local mapping from BISAC/LCSH subject strings to normalized genres.
- Add `group::plan_genres(config, books) -> GroupPlan`.
- Extend `RunReport` with per-plan apply stats.
- Apply each `GroupPlan` (each root has its own marker).
- One book may link under several genres; nested genre paths are possible
  because `GroupPlan.links` keys are full paths.

### 17.2 Watch mode

The intended shape:

- `notify` (inotify on Linux) watches the library root recursively.
- Ignore events under `by_author` (and future group roots) to avoid feedback
  loops.
- Maintain an in-memory `LibraryIndex` of path -> `Book`/`ResolvedBook`.
- Debounce/batch events for 1–2 seconds.
- On add/modify: parse metadata, resolve authors, update index.
- On remove: drop from index.
- Rebuild the `GroupPlan` from the index and call `apply`; the diff is cheap.
- Keep the authority cache and resolver across events.
- On network failure, keep the existing tree, log, and retry on the next event
  with backoff.
- Add a lock file so a manual run and a watch daemon cannot apply concurrently.
- Add a `watch` subcommand or `--watch` flag later. `Engine::run_once` is
  already the reusable cycle.

### 17.3 Other follow-ups

- Optional per-user `$XDG_CONFIG_HOME/epubs2dirs/config.toml` lookup (first
  existing file wins; no merge with `/etc` in v0.1).
- `--offline` and `--refresh-authorities` flags.
- Natural-name author directory style.
- Configurable role filtering.
- Exclude globs / hidden-directory policy.
- Parallel metadata parsing with a bounded worker pool.
- JSON run report.
- Hardlink or copy fallback (would require a same-device check).
- Windows symlink support.
- Offline bulk LC authority index for airgapped deployments.
- Deployment examples for non-NixOS systems.

## 18. Dependencies and MSRV

```toml
[package]
name = "epubs2dirs"
version = "0.1.0"
edition = "2024"
rust-version = "1.88"

[dependencies]
anyhow = "1"
clap = { version = "4", features = ["derive", "env"] }
serde = { version = "1", features = ["derive"] }
toml = "1"
rbook = { version = "0.7", default-features = false, features = ["prelude"] }
walkdir = "2"
ureq = { version = "3", features = ["json", "gzip"] }
serde_json = "1"
unicode-normalization = "0.1"
pathdiff = "0.2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
tempfile = "3"
fs2 = "0.4"

[dev-dependencies]
zip = { version = "9", default-features = false, features = ["deflate-flate2-zlib-rs"] }
```

Notes:

- `rbook` 0.7 requires Rust 1.88. If a lower MSRV is required, switch to the
  `epub` crate and implement file-as/role extraction manually.
- `ureq` feature names may need adjusting for the exact 3.x release; the design
  only requires JSON parsing, gzip decoding, and TLS.
- `fs2` provides the advisory run lock; `tempfile` provides safe unique marker
  and cache temporaries.
- The Nix devshell sets `RUST_SRC_PATH` from `rustPlatform.rustLibSrc`; the
  flake source filter and `.gitignore` exclude `target`, `result`, and
  `.direnv`.
- License is not finalized; dual `MIT OR Apache-2.0` is the suggested default.

## 19. Nix packaging and NixOS module

`nix/package.nix` is the single package definition. It reads the version from
`Cargo.toml` and filters `.git`, `target`, `result`, and `.direnv`. It is used
by:

- `packages.${system}.default` and `packages.${system}.epubs2dirs`;
- `overlays.default`, exposing `pkgs.epubs2dirs`;
- the NixOS module's default `package`, through `pkgs.callPackage`.

The module therefore builds against the consumer's nixpkgs; the flake package
builds against the flake's nixpkgs. The flake also exports
`apps.${system}.default` and `nixosModules.default` / `nixosModules.epubs2dirs`.

`services.epubs2dirs`:

- Accepts exactly one of `settings` or `configFile`.
  - `settings` is a typed submodule with `root`, optional `by_author`, and
    optional `author_dir_style`.
  - `settings` is rendered with `pkgs.formats.toml`; both paths install the
    result at `/etc/epubs2dirs/config.toml`.
- Requires `settings.root` to be an absolute **string**. A Nix path literal
  would copy the library into the Nix store.
- Defaults to user `epubs2dirs` and group `media`. The module creates the
  default user, declares the configured group (except `root`) so it merges with
  any existing definition, and assumes a custom user already exists.
  `supplementaryGroups` adds access groups.
- Runs a oneshot systemd service:
  - `After`/`Wants` `network-online.target`;
  - `RequiresMountsFor` the configured library root when `settings` is used;
  - `CacheDirectory=epubs2dirs` plus `XDG_CACHE_HOME=/var/cache`, giving
    `/var/cache/epubs2dirs/authorities.json`;
  - a six-hour start timeout for large first runs;
  - `extraArgs` for runtime flags such as `--strict` and `--allow-partial`.
- New `By Author` directories and the marker inherit group `media`, matching a
  `media:media` library. The library root must be writable by the service
  user/group, and `dir2opds` should run with read access to both trees.
- Enables a daily timer by default:
  - `OnCalendar=daily`, `Persistent=true`;
  - when the timer is enabled the service is timer-driven;
  - when disabled, the service runs at boot via `multi-user.target`.
- Adds flake checks for the package and for both module configuration paths on
  Linux. No VM test is included in v0.1.

## Appendix A: CLI and config examples

```bash
# Use /etc/epubs2dirs/config.toml, or CLI-only settings.
epubs2dirs --root /srv/books

# Override both paths.
epubs2dirs --root /srv/books --by-author "/srv/books/By Author"

# Keep LC dates in directory names for this run.
epubs2dirs --root /srv/books --author-dir-style heading

# Preview and fail on any unresolved/unreadable book.
epubs2dirs --root /srv/books --dry-run --strict

# Use an alternate config file.
EPUBS2DIRS_CONFIG=./epubs2dirs.toml epubs2dirs
```

```toml
root = "/srv/books"
by_author = "By Author"
author_dir_style = "heading-no-dates"
```

## Appendix B: Suggest 2.0 response shape

Abridged example for `q=Twain, Mark&searchtype=leftanchored&count=50`:

```json
{
  "q": "Twain, Mark",
  "count": 4,
  "pagesize": 50,
  "hits": [
    {
      "suggestLabel": "Twain, Mark, 1835-1910",
      "uri": "http://id.loc.gov/authorities/names/n79021164",
      "aLabel": "Twain, Mark, 1835-1910",
      "vLabel": "",
      "more": {
        "rdftypes": ["PersonalName", "SimpleType", "Name", "Authority"]
      }
    }
  ]
}
```

The client deserializes only the fields it needs and ignores the large
`more.nonlatinLabels`/vernacular payloads.

## Appendix C: Behavior summary

- Scan regular `.epub` files only; never follow source symlinks.
- Preserve the original files; create relative symlinks only.
- Normalize authors conservatively; prefer fallback over a wrong match.
- Create one flat directory per resolved author.
- Keep the output tree self-healing through a marker + diff apply.
- Never modify an unmarked directory.
- Resolve everything before writing anything.
- Leave clear seams for genre plans and a watch loop.

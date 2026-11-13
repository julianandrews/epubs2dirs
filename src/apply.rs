use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::fsutil::{path_is_within, relative_target, short_hash, unique_token};
use crate::group::GroupPlan;

const MARKER_NAME: &str = ".epubs2dirs.json";
const MARKER_VERSION: u32 = 1;
const MARKER_TEMP_PREFIX: &str = ".epubs2dirs.json.tmp-";

/// Holds an advisory lock for a library/output pair.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

/// Acquire the advisory lock used to serialize runs for the same paths.
pub fn acquire_lock(source_root: &Path, output_root: &Path) -> anyhow::Result<RunLock> {
    let key = format!("{}|{}", source_root.display(), output_root.display());
    let path = std::env::temp_dir().join(format!(".epubs2dirs-{}.lock", short_hash(&key)));
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("open lock file {}", path.display()))?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(RunLock { _file: file }),
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => bail!(
            "another epubs2dirs run is already using {}",
            output_root.display()
        ),
        Err(err) => Err(err).with_context(|| format!("lock {}", path.display())),
    }
}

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

#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    version: u32,
    source_root: PathBuf,
    by_author: PathBuf,
    tool_version: String,
}

/// Validate ownership, preflight path conflicts, then reconcile the tree.
/// With `dry_run`, compute the same report without writing anything.
pub fn apply(plan: &GroupPlan, options: ApplyOptions) -> anyhow::Result<ApplyReport> {
    let root = &plan.root;
    let mut report = ApplyReport::default();

    validate(plan)?;
    preflight(plan, &mut report)?;

    if options.dry_run {
        let current = collect_links(root, &mut report.warnings)?;
        let desired: BTreeSet<PathBuf> = plan.links.keys().cloned().collect();
        for (link_path, target) in &plan.links {
            if current.contains(link_path) {
                if link_targets(link_path, target) {
                    report.unchanged += 1;
                } else {
                    report.replaced += 1;
                }
            } else {
                report.created += 1;
            }
        }
        report.removed = current.difference(&desired).count();
        report.created_dirs = planned_created_dirs(plan);
        report.removed_dirs = planned_removed_dirs(root, &desired, &mut report.warnings)?;
        return Ok(report);
    }

    fs::create_dir_all(root)
        .with_context(|| format!("create managed directory {}", root.display()))?;
    let marker_path = root.join(MARKER_NAME);
    cleanup_marker_temps(root)?;
    if !marker_path.exists() {
        write_marker(plan, &marker_path)?;
    }

    let new_dirs = planned_created_dirs(plan);

    for (link_path, target) in &plan.links {
        let parent = link_path
            .parent()
            .with_context(|| format!("link path has no parent: {}", link_path.display()))?;
        fs::create_dir_all(parent)
            .with_context(|| format!("create link directory {}", parent.display()))?;

        if link_path.exists() || fs::symlink_metadata(link_path).is_ok() {
            if link_targets(link_path, target) {
                report.unchanged += 1;
                continue;
            }
            replace_symlink(link_path, target)?;
            report.replaced += 1;
        } else {
            create_symlink(link_path, target)?;
            report.created += 1;
        }

        if fs::metadata(link_path).is_err() {
            report.warnings.push(format!(
                "created broken symlink {} -> {}",
                link_path.display(),
                target.display()
            ));
        }
    }
    report.created_dirs = new_dirs;

    let current = collect_links(root, &mut report.warnings)?;
    let desired: BTreeSet<PathBuf> = plan.links.keys().cloned().collect();
    for stale in current.difference(&desired) {
        match fs::remove_file(stale) {
            Ok(()) => report.removed += 1,
            Err(err) => report
                .warnings
                .push(format!("remove stale symlink {}: {err}", stale.display())),
        }
    }

    prune_empty_dirs(root, &mut report)?;

    Ok(report)
}

/// Read-only validation of a plan's managed-directory ownership and paths.
pub fn validate(plan: &GroupPlan) -> anyhow::Result<()> {
    validate_plan_paths(plan)?;
    validate_root(plan)
}

/// Count symlinks under a managed root without modifying anything.
pub(crate) fn has_managed_links(root: &Path) -> anyhow::Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    for result in WalkDir::new(root).follow_links(false).min_depth(1) {
        match result {
            Ok(entry) if entry.file_type().is_symlink() => return Ok(true),
            Ok(_) => {}
            Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

fn validate_plan_paths(plan: &GroupPlan) -> anyhow::Result<()> {
    if plan.root.as_os_str().is_empty() || plan.source_root.as_os_str().is_empty() {
        bail!("managed root and library root must not be empty");
    }
    if has_parent_dir(&plan.root) || has_parent_dir(&plan.source_root) {
        bail!("managed paths must not contain `..` components");
    }
    if plan.source_root.starts_with(&plan.root) {
        bail!(
            "managed root {} must not be the library root or an ancestor of it",
            plan.root.display()
        );
    }
    for (link_path, target) in &plan.links {
        if has_parent_dir(link_path) || has_parent_dir(target) {
            bail!("link paths and targets must not contain `..` components");
        }
        if !path_is_within(link_path, &plan.root) {
            bail!(
                "link path escapes managed directory: {}",
                link_path.display()
            );
        }
        if !path_is_within(target, &plan.source_root) {
            bail!("link target escapes library root: {}", target.display());
        }
    }
    Ok(())
}

fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn planned_created_dirs(plan: &GroupPlan) -> usize {
    let mut missing = BTreeSet::new();
    for link_path in plan.links.keys() {
        if let Some(parent) = link_path.parent()
            && !parent.exists()
        {
            missing.insert(parent.to_path_buf());
        }
    }
    missing.len()
}

fn planned_removed_dirs(
    root: &Path,
    desired: &BTreeSet<PathBuf>,
    warnings: &mut Vec<String>,
) -> anyhow::Result<usize> {
    if !root.exists() {
        return Ok(0);
    }

    let mut dirs: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut kept_entries = Vec::new();
    let mut regular_file_dirs = BTreeSet::new();

    for result in WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = match result {
            Ok(entry) => entry,
            Err(err) => {
                warnings.push(format!("walk managed directory: {err}"));
                continue;
            }
        };
        let path = entry.path().to_path_buf();
        let file_type = entry.file_type();
        if file_type.is_dir() {
            dirs.entry(path.clone()).or_insert(0);
            kept_entries.push(path);
        } else if file_type.is_symlink() {
            if desired.contains(&path) {
                kept_entries.push(path);
            }
        } else {
            if let Some(parent) = path.parent()
                && parent != root
            {
                regular_file_dirs.insert(parent.to_path_buf());
            }
            kept_entries.push(path);
        }
    }

    for path in kept_entries {
        if let Some(parent) = path.parent()
            && parent != root
        {
            *dirs.entry(parent.to_path_buf()).or_insert(0) += 1;
        }
    }

    for dir in regular_file_dirs {
        warnings.push(format!(
            "leaving non-empty managed directory with regular files: {}",
            dir.display()
        ));
    }

    let mut ordered: Vec<PathBuf> = dirs.keys().cloned().collect();
    ordered.sort_by_key(|path| std::cmp::Reverse(path.components().count()));

    let mut removed = 0;
    for dir in ordered {
        let children = dirs.get(&dir).copied().unwrap_or(0);
        if children == 0 {
            removed += 1;
            if let Some(parent) = dir.parent()
                && parent != root
                && let Some(count) = dirs.get_mut(parent)
            {
                *count = count.saturating_sub(1);
            }
        }
    }
    Ok(removed)
}

fn validate_root(plan: &GroupPlan) -> anyhow::Result<()> {
    let root = &plan.root;
    if !root.exists() {
        return Ok(());
    }
    let metadata =
        fs::metadata(root).with_context(|| format!("stat managed directory {}", root.display()))?;
    if !metadata.is_dir() {
        bail!("managed path is not a directory: {}", root.display());
    }

    let marker_path = root.join(MARKER_NAME);
    if marker_path.exists() {
        let text = fs::read_to_string(&marker_path)
            .with_context(|| format!("read marker {}", marker_path.display()))?;
        let marker: Marker = serde_json::from_str(&text)
            .with_context(|| format!("parse marker {}", marker_path.display()))?;
        if marker.version != MARKER_VERSION {
            bail!(
                "unsupported managed-directory marker version {} at {}",
                marker.version,
                marker_path.display()
            );
        }
        if marker.source_root != plan.source_root {
            bail!(
                "{} was generated for library root {}; current root is {}",
                root.display(),
                marker.source_root.display(),
                plan.source_root.display()
            );
        }
        if marker.by_author != plan.root {
            bail!(
                "{} was generated for output root {}; current output root is {}",
                root.display(),
                marker.by_author.display(),
                plan.root.display()
            );
        }
        return Ok(());
    }

    let entries =
        fs::read_dir(root).with_context(|| format!("read managed directory {}", root.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("read managed directory {}", root.display()))?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(MARKER_TEMP_PREFIX)
        {
            continue;
        }
        bail!(
            "refusing to manage non-empty directory {}: missing {} marker",
            root.display(),
            MARKER_NAME
        );
    }
    Ok(())
}

fn cleanup_marker_temps(root: &Path) -> anyhow::Result<()> {
    let entries =
        fs::read_dir(root).with_context(|| format!("read managed directory {}", root.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("read managed directory {}", root.display()))?;
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(MARKER_TEMP_PREFIX)
        {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("stat stale marker temporary {}", path.display()))?;
        if metadata.file_type().is_file() || metadata.file_type().is_symlink() {
            fs::remove_file(&path)
                .with_context(|| format!("remove stale marker temporary {}", path.display()))?;
        }
    }
    Ok(())
}

fn preflight(plan: &GroupPlan, report: &mut ApplyReport) -> anyhow::Result<()> {
    let root = &plan.root;
    for (link_path, target) in &plan.links {
        if !path_is_within(link_path, root) {
            bail!(
                "link path escapes managed directory: {}",
                link_path.display()
            );
        }
        let parent = link_path
            .parent()
            .with_context(|| format!("link path has no parent: {}", link_path.display()))?;
        check_parent_chain(root, parent)?;

        if let Ok(metadata) = fs::symlink_metadata(link_path)
            && !metadata.file_type().is_symlink()
        {
            bail!(
                "cannot create symlink at {}: a non-symlink already exists there",
                link_path.display()
            );
        }

        if fs::metadata(target).is_err() {
            report.warnings.push(format!(
                "source file is missing or unreadable: {}",
                target.display()
            ));
        }
    }
    Ok(())
}

fn check_parent_chain(root: &Path, parent: &Path) -> anyhow::Result<()> {
    let mut current = Some(parent);
    while let Some(path) = current {
        if !path_is_within(path, root) {
            break;
        }
        if let Ok(metadata) = fs::symlink_metadata(path) {
            if metadata.file_type().is_symlink() {
                bail!(
                    "refusing to traverse symlink in managed tree: {}",
                    path.display()
                );
            }
            if !metadata.is_dir() {
                bail!("link parent is not a directory: {}", path.display());
            }
        }
        if path == root {
            break;
        }
        current = path.parent();
    }
    Ok(())
}

fn write_marker(plan: &GroupPlan, path: &Path) -> anyhow::Result<()> {
    let marker = Marker {
        version: MARKER_VERSION,
        source_root: plan.source_root.clone(),
        by_author: plan.root.clone(),
        tool_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&marker)?;
    let parent = path
        .parent()
        .with_context(|| format!("marker path has no parent: {}", path.display()))?;
    let mut temp = tempfile::Builder::new()
        .prefix(MARKER_TEMP_PREFIX)
        .tempfile_in(parent)
        .with_context(|| format!("create marker temporary in {}", parent.display()))?;
    temp.write_all(&bytes)
        .with_context(|| format!("write marker temporary {}", temp.path().display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("sync marker temporary {}", temp.path().display()))?;
    temp.persist_noclobber(path)
        .map_err(|err| anyhow::anyhow!("install marker {}: {}", path.display(), err.error))?;
    sync_dir(parent);
    Ok(())
}

fn link_targets(link_path: &Path, target: &Path) -> bool {
    let Some(parent) = link_path.parent() else {
        return false;
    };
    let Ok(expected) = relative_target(target, parent) else {
        return false;
    };
    fs::read_link(link_path).is_ok_and(|actual| actual == expected)
}

fn create_symlink(link_path: &Path, target: &Path) -> anyhow::Result<()> {
    let parent = link_path
        .parent()
        .with_context(|| format!("link path has no parent: {}", link_path.display()))?;
    let relative = relative_target(target, parent)?;
    symlink(&relative, link_path).with_context(|| format!("create symlink {}", link_path.display()))
}

fn replace_symlink(link_path: &Path, target: &Path) -> anyhow::Result<()> {
    let parent = link_path
        .parent()
        .with_context(|| format!("link path has no parent: {}", link_path.display()))?;
    let relative = relative_target(target, parent)?;
    for _ in 0..32 {
        let temp = parent.join(format!(".epubs2dirs-tmp-{}", unique_token()));
        match symlink(&relative, &temp) {
            Ok(()) => {
                if let Err(err) = fs::rename(&temp, link_path) {
                    let _ = fs::remove_file(&temp);
                    return Err(anyhow::anyhow!(
                        "replace symlink {}: {err}",
                        link_path.display()
                    ));
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("create temporary symlink {}", temp.display()));
            }
        }
    }
    bail!(
        "could not allocate a temporary symlink in {}",
        parent.display()
    )
}

#[cfg(unix)]
fn sync_dir(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_path: &Path) {}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(not(any(unix, windows)))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}

fn collect_links(root: &Path, warnings: &mut Vec<String>) -> anyhow::Result<BTreeSet<PathBuf>> {
    let mut links = BTreeSet::new();
    if !root.exists() {
        return Ok(links);
    }
    for result in WalkDir::new(root).follow_links(false).min_depth(1) {
        match result {
            Ok(entry) if entry.file_type().is_symlink() => {
                links.insert(entry.path().to_path_buf());
            }
            Ok(_) => {}
            Err(err) => warnings.push(format!("walk managed directory: {err}")),
        }
    }
    Ok(links)
}

fn prune_empty_dirs(root: &Path, report: &mut ApplyReport) -> anyhow::Result<()> {
    let mut dirs = Vec::new();
    for result in WalkDir::new(root).follow_links(false).min_depth(1) {
        match result {
            Ok(entry) if entry.file_type().is_dir() => {
                let path = entry.path().to_path_buf();
                if let Ok(entries) = fs::read_dir(&path) {
                    let has_regular_file = entries.flatten().any(|entry| {
                        entry
                            .file_type()
                            .map(|kind| kind.is_file())
                            .unwrap_or(false)
                    });
                    if has_regular_file {
                        report.warnings.push(format!(
                            "leaving non-empty managed directory with regular files: {}",
                            path.display()
                        ));
                    }
                }
                dirs.push(path);
            }
            Ok(_) => {}
            Err(err) => report
                .warnings
                .push(format!("walk managed directory: {err}")),
        }
    }
    dirs.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for dir in dirs {
        let is_empty = fs::read_dir(&dir)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if is_empty {
            match fs::remove_dir(&dir) {
                Ok(()) => report.removed_dirs += 1,
                Err(err) => report
                    .warnings
                    .push(format!("remove empty directory {}: {err}", dir.display())),
            }
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    struct Fixture {
        _temp: tempfile::TempDir,
        plan: GroupPlan,
        source: PathBuf,
        by_author: PathBuf,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("book.epub");
        fs::write(&source, b"x").unwrap();
        let mut plan = GroupPlan::new(root, by_author.clone());
        plan.insert(by_author.join("Author/book.epub"), source.clone());
        Fixture {
            _temp: temp,
            plan,
            source,
            by_author,
        }
    }

    fn run(plan: &GroupPlan) -> ApplyReport {
        apply(plan, ApplyOptions::default()).unwrap()
    }

    #[test]
    fn creates_marker_and_relative_symlink() {
        let fixture = fixture();
        let report = run(&fixture.plan);
        assert_eq!(report.created, 1);
        assert_eq!(report.created_dirs, 1);
        let link = fixture.by_author.join("Author/book.epub");
        assert!(link.is_symlink());
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("../../library/book.epub")
        );
        assert!(fixture.by_author.join(".epubs2dirs.json").is_file());
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(&fixture.source).unwrap()
        );
    }

    #[test]
    fn second_run_is_idempotent() {
        let fixture = fixture();
        run(&fixture.plan);
        let report = run(&fixture.plan);
        assert_eq!(report.created, 0);
        assert_eq!(report.replaced, 0);
        assert_eq!(report.unchanged, 1);
        assert_eq!(report.removed, 0);
    }

    #[test]
    fn replaces_changed_target_and_prunes_stale_links() {
        let mut fixture = fixture();
        run(&fixture.plan);
        let link = fixture.by_author.join("Author/book.epub");
        let new_source = fixture.source.with_file_name("new.epub");
        fs::write(&new_source, b"y").unwrap();
        fixture.plan.insert(link.clone(), new_source.clone());
        let report = run(&fixture.plan);
        assert_eq!(report.replaced, 1);
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(&new_source).unwrap()
        );

        fixture.plan.links.clear();
        let report = run(&fixture.plan);
        assert_eq!(report.removed, 1);
        assert_eq!(report.removed_dirs, 1);
        assert!(!link.exists());
        assert!(!fixture.by_author.join("Author").exists());
    }

    #[test]
    fn dry_run_does_not_create_anything() {
        let fixture = fixture();
        let report = apply(&fixture.plan, ApplyOptions { dry_run: true }).unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.created_dirs, 1);
        assert!(!fixture.by_author.exists());
    }

    #[test]
    fn refuses_unmarked_non_empty_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&by_author).unwrap();
        fs::write(by_author.join("keep.txt"), b"keep").unwrap();
        let source = root.join("book.epub");
        fs::write(&source, b"x").unwrap();
        let mut plan = GroupPlan::new(root, by_author.clone());
        plan.insert(by_author.join("Author/book.epub"), source);

        let err = apply(&plan, ApplyOptions::default()).unwrap_err();
        assert!(err.to_string().contains("refusing to manage"));
        assert!(by_author.join("keep.txt").exists());
    }

    #[test]
    fn refuses_marker_root_mismatch() {
        let mut fixture = fixture();
        run(&fixture.plan);
        fixture.plan.source_root = fixture.plan.source_root.parent().unwrap().to_path_buf();
        let err = apply(&fixture.plan, ApplyOptions::default()).unwrap_err();
        assert!(err.to_string().contains("generated for library root"));
    }

    #[test]
    fn refuses_regular_file_at_link_path() {
        let fixture = fixture();
        run(&fixture.plan);
        let link = fixture.by_author.join("Author/book.epub");
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"not a link").unwrap();

        let err = apply(&fixture.plan, ApplyOptions::default()).unwrap_err();
        assert!(err.to_string().contains("non-symlink"));
        assert_eq!(fs::read(&link).unwrap(), b"not a link");
    }

    #[test]
    fn cleans_stale_marker_temporaries() {
        let fixture = fixture();
        fs::create_dir_all(&fixture.by_author).unwrap();
        let stale = fixture.by_author.join(".epubs2dirs.json.tmp-crashed");
        fs::write(&stale, b"stale").unwrap();

        let report = run(&fixture.plan);
        assert_eq!(report.created, 1);
        assert!(!stale.exists());
        assert!(fixture.by_author.join(".epubs2dirs.json").is_file());
    }

    #[test]
    fn rejects_parent_dir_link_paths() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        fs::create_dir_all(&source_root).unwrap();
        let source = source_root.join("book.epub");
        fs::write(&source, b"x").unwrap();

        let mut plan = GroupPlan::new(source_root, by_author.clone());
        plan.insert(by_author.join("../outside/book.epub"), source);

        let err = apply(&plan, ApplyOptions { dry_run: true }).unwrap_err();
        assert!(err.to_string().contains(".."));
    }

    #[test]
    fn rejects_targets_outside_library_root() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        fs::create_dir_all(&source_root).unwrap();
        let outside = temp.path().join("outside.epub");
        fs::write(&outside, b"x").unwrap();

        let mut plan = GroupPlan::new(source_root, by_author.clone());
        plan.insert(by_author.join("Author/book.epub"), outside);

        let err = apply(&plan, ApplyOptions { dry_run: true }).unwrap_err();
        assert!(err.to_string().contains("target escapes"));
    }

    #[test]
    fn replaces_absolute_symlink_with_relative_target() {
        let fixture = fixture();
        run(&fixture.plan);
        let link = fixture.by_author.join("Author/book.epub");
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&fixture.source, &link).unwrap();

        let report = run(&fixture.plan);
        assert_eq!(report.replaced, 1);
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("../../library/book.epub")
        );
    }

    #[test]
    fn dry_run_predicts_directory_removals() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        fs::create_dir_all(&source_root).unwrap();
        let source_a = source_root.join("a.epub");
        let source_b = source_root.join("b.epub");
        fs::write(&source_a, b"a").unwrap();
        fs::write(&source_b, b"b").unwrap();

        let mut plan = GroupPlan::new(source_root.clone(), by_author.clone());
        plan.insert(by_author.join("Author A/a.epub"), source_a);
        plan.insert(by_author.join("Author B/b.epub"), source_b);
        run(&plan);

        plan.links.remove(&by_author.join("Author B/b.epub"));
        let report = apply(&plan, ApplyOptions { dry_run: true }).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.removed_dirs, 1);
        assert_eq!(report.created_dirs, 0);
        assert!(by_author.join("Author B/b.epub").exists());
    }

    #[test]
    fn advisory_lock_rejects_second_run() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("library");
        let by_author = temp.path().join("By Author");
        let _lock = acquire_lock(&source_root, &by_author).unwrap();
        let err = acquire_lock(&source_root, &by_author).unwrap_err();
        assert!(err.to_string().contains("already using"));
    }
}

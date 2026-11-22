use std::fmt::Write;

use crate::engine::RunReport;

/// Render the human-readable summary printed after a run.
pub fn render_summary(report: &RunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Scanned: {} books", report.scanned);
    if report.skipped > 0 {
        let _ = writeln!(out, "Skipped: {} without usable metadata", report.skipped);
    }
    if report.metadata_errors > 0 {
        let _ = writeln!(out, "Metadata errors: {}", report.metadata_errors);
    }
    let _ = writeln!(
        out,
        "Authors: {} unique ({} matched, {} fallback, {} ambiguous)",
        report.unique_authors, report.matched, report.fallback, report.ambiguous
    );

    match &report.apply {
        Some(apply) => {
            let label = if report.dry_run {
                "By Author (planned)"
            } else {
                "By Author"
            };
            let _ = writeln!(
                out,
                "{label}: {} links ({} created, {} replaced, {} unchanged, {} removed)",
                apply.created + apply.replaced + apply.unchanged,
                apply.created,
                apply.replaced,
                apply.unchanged,
                apply.removed
            );
            if apply.created_dirs > 0 || apply.removed_dirs > 0 {
                let _ = writeln!(
                    out,
                    "Directories: {} created, {} removed",
                    apply.created_dirs, apply.removed_dirs
                );
            }
            if report.dry_run {
                let _ = writeln!(out, "Dry run: no filesystem changes were written.");
            }
        }
        None => {
            let _ = writeln!(out, "By Author: not modified");
        }
    }

    if !report.unresolved_authors.is_empty() {
        let _ = writeln!(out, "Unresolved authors:");
        for line in &report.unresolved_authors {
            let _ = writeln!(out, "  {line}");
        }
    }

    if !report.strict_violations.is_empty() {
        let _ = writeln!(out, "Strict violations:");
        for line in &report.strict_violations {
            let _ = writeln!(out, "  {line}");
        }
    }

    if !report.warnings.is_empty() {
        let _ = writeln!(out, "Warnings:");
        for line in report.warnings.iter().take(50) {
            let _ = writeln!(out, "  {line}");
        }
        if report.warnings.len() > 50 {
            let _ = writeln!(
                out,
                "  ... and {} more (see warnings on stderr)",
                report.warnings.len() - 50
            );
        }
    }

    out
}

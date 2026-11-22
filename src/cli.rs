use std::path::PathBuf;

use clap::Parser;

use crate::config::AuthorDirStyle;

/// Create an author-oriented symlink view of an EPUB, PDF, and DJVU library for dir2opds.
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

    /// Fail if any supported book cannot be read or any author is unresolved/ambiguous.
    #[arg(long)]
    pub strict: bool,

    /// Allow an empty scan to prune an existing By Author tree.
    #[arg(long)]
    pub allow_empty: bool,

    /// Allow applying when scanning is incomplete (unreadable entries or
    /// deliberately skipped symlinked books/directories).
    #[arg(long)]
    pub allow_partial: bool,

    /// Increase log verbosity: -v = debug, -vv = trace.
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

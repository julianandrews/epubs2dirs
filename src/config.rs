use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::cli::Cli;
use crate::fsutil::{absolute_raw, canonicalize_allow_missing};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/epubs2dirs/config.toml";
pub const DEFAULT_BY_AUTHOR: &str = "By Author";

/// How LC headings are rendered as author directory names.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize, clap::ValueEnum,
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
    pub fn load(cli: Cli) -> anyhow::Result<Self> {
        let explicit_config = cli.config.clone();
        let config_path = explicit_config
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));

        let file = if config_path.is_file() {
            Some(read_config(&config_path)?)
        } else if explicit_config.is_some() {
            bail!(
                "config file not found: {} (from --config or EPUBS2DIRS_CONFIG)",
                config_path.display()
            );
        } else {
            None
        };

        let config_dir = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let root = match (cli.root, file.as_ref().and_then(|f| f.root.clone())) {
            (Some(path), _) => {
                if path.as_os_str().is_empty() {
                    bail!("library root must not be empty");
                }
                absolute_raw(&path)
            }
            (None, Some(path)) if path.as_os_str().is_empty() => {
                bail!("library root must not be empty")
            }
            (None, Some(path)) if path.is_absolute() => path,
            (None, Some(path)) => config_dir.join(path),
            (None, None) => bail!(
                "library root is required: pass --root or set `root` in {}",
                config_path.display()
            ),
        };
        let root = canonicalize_root(&root)?;
        if root.to_str().is_none() {
            bail!("library root must be valid UTF-8 (required by the managed marker)");
        }

        let raw_by_author = cli
            .by_author
            .or_else(|| file.as_ref().and_then(|f| f.by_author.clone()))
            .unwrap_or_else(|| PathBuf::from(DEFAULT_BY_AUTHOR));
        if raw_by_author.as_os_str().is_empty() {
            bail!("by_author must not be empty");
        }
        let raw_by_author = if raw_by_author.is_absolute() {
            raw_by_author
        } else {
            root.join(raw_by_author)
        };
        let by_author = canonicalize_allow_missing(&raw_by_author)
            .with_context(|| format!("resolve output path {}", raw_by_author.display()))?;
        if by_author.to_str().is_none() {
            bail!("by_author must be valid UTF-8 (required by the managed marker)");
        }

        if by_author == root || root.starts_with(&by_author) {
            bail!(
                "by_author must not be the library root or an ancestor of it: {}",
                by_author.display()
            );
        }
        if by_author.exists() && !by_author.is_dir() {
            bail!(
                "by_author exists but is not a directory: {}",
                by_author.display()
            );
        }
        if !by_author.starts_with(&root) {
            tracing::warn!(
                by_author = %by_author.display(),
                root = %root.display(),
                "by_author is outside the library root; dir2opds may reject symlinks \
                 whose targets resolve outside its trusted root"
            );
        }

        let author_dir_style = cli
            .author_dir_style
            .or_else(|| file.and_then(|f| f.author_dir_style))
            .unwrap_or_default();

        Ok(Self {
            root,
            by_author,
            author_dir_style,
            dry_run: cli.dry_run,
            strict: cli.strict,
            allow_empty: cli.allow_empty,
            allow_partial: cli.allow_partial,
        })
    }

    /// Every managed output root that scanning must exclude.
    /// v0.1 returns `by_author`; future genre roots join this list.
    pub fn managed_roots(&self) -> Vec<PathBuf> {
        vec![self.by_author.clone()]
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    root: Option<PathBuf>,
    by_author: Option<PathBuf>,
    author_dir_style: Option<AuthorDirStyle>,
}

fn read_config(path: &Path) -> anyhow::Result<FileConfig> {
    let text =
        fs::read_to_string(path).with_context(|| format!("read config file {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parse config file {}", path.display()))
}

fn canonicalize_root(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = absolute_raw(path);
    let canonical = fs::canonicalize(&absolute)
        .with_context(|| format!("resolve library root {}", absolute.display()))?;
    let metadata = fs::metadata(&canonical)
        .with_context(|| format!("stat library root {}", canonical.display()))?;
    if !metadata.is_dir() {
        bail!("library root is not a directory: {}", canonical.display());
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn cli(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("epubs2dirs").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn merges_cli_over_config() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(
            &config_path,
            format!(
                "root = \"{}\"\nby_author = \"From Config\"\nauthor_dir_style = \"heading\"\n",
                root.display()
            ),
        )
        .unwrap();

        let cli = cli(&[
            "--config",
            config_path.to_str().unwrap(),
            "--by-author",
            "From CLI",
        ]);
        let config = Config::load(cli).unwrap();
        assert_eq!(config.root, root.canonicalize().unwrap());
        assert_eq!(
            config.by_author,
            root.canonicalize().unwrap().join("From CLI")
        );
        assert_eq!(config.author_dir_style, AuthorDirStyle::Heading);
    }

    #[test]
    fn defaults_by_author_under_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, format!("root = \"{}\"\n", root.display())).unwrap();

        let config = Config::load(cli(&["--config", config_path.to_str().unwrap()])).unwrap();
        assert_eq!(
            config.by_author,
            root.canonicalize().unwrap().join("By Author")
        );
        assert_eq!(config.author_dir_style, AuthorDirStyle::HeadingNoDates);
        assert_eq!(config.managed_roots(), vec![config.by_author.clone()]);
    }

    #[test]
    fn resolves_relative_root_against_config_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, "root = \"library\"\n").unwrap();

        let config = Config::load(cli(&["--config", config_path.to_str().unwrap()])).unwrap();
        assert_eq!(config.root, root.canonicalize().unwrap());
    }

    #[test]
    fn rejects_missing_explicit_config() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.toml");
        let err = Config::load(cli(&["--config", missing.to_str().unwrap()])).unwrap_err();
        assert!(err.to_string().contains("config file not found"));
    }

    #[test]
    fn rejects_output_as_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, format!("root = \"{}\"\n", root.display())).unwrap();

        let err = Config::load(cli(&[
            "--config",
            config_path.to_str().unwrap(),
            "--by-author",
            root.to_str().unwrap(),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("must not be the library root"));
    }

    #[test]
    fn rejects_unknown_config_keys() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(
            &config_path,
            format!("root = \"{}\"\nunknown_key = true\n", root.display()),
        )
        .unwrap();

        let err = Config::load(cli(&["--config", config_path.to_str().unwrap()])).unwrap_err();
        assert!(err.to_string().contains("parse config file"));
    }

    #[test]
    fn rejects_empty_root_and_by_author() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();

        let empty_root_config = temp.path().join("empty-root.toml");
        fs::write(&empty_root_config, "root = \"\"\n").unwrap();
        let err =
            Config::load(cli(&["--config", empty_root_config.to_str().unwrap()])).unwrap_err();
        assert!(err.to_string().contains("root must not be empty"));

        let empty_by_author_config = temp.path().join("empty-by-author.toml");
        fs::write(
            &empty_by_author_config,
            format!("root = \"{}\"\nby_author = \"\"\n", root.display()),
        )
        .unwrap();
        let err =
            Config::load(cli(&["--config", empty_by_author_config.to_str().unwrap()])).unwrap_err();
        assert!(err.to_string().contains("by_author must not be empty"));
    }

    #[test]
    fn carries_allow_flags() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, format!("root = \"{}\"\n", root.display())).unwrap();

        let config = Config::load(cli(&[
            "--config",
            config_path.to_str().unwrap(),
            "--allow-empty",
            "--allow-partial",
        ]))
        .unwrap();
        assert!(config.allow_empty);
        assert!(config.allow_partial);
    }
}

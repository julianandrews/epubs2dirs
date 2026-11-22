# epubs2dirs

Create author-oriented symlink views of an EPUB, PDF, and DJVU library for
[`dir2opds`](https://github.com/dubyte/dir2opds).

`epubs2dirs` scans a library recursively, reads embedded book metadata,
normalizes authors with the Library of Congress Name Authority File, and
creates:

```text
By Author/
  Asimov, Isaac/
    Foundation.epub -> ../../library/asimov/Foundation.epub
  Twain, Mark/
    Tom Sawyer.epub -> ../../library/twain/Tom Sawyer.epub
  Unknown Author/
    broken.epub -> ...
```

The original files are never moved, copied, or modified. The generated tree
contains relative symlinks and is reconciled on each run.

## Build

```bash
cargo build --release
install -m 0755 target/release/epubs2dirs /usr/local/bin/epubs2dirs
```

The minimum Rust version is 1.89 (required by `djvu-rs`).

### Nix

A flake with a Rust devshell, package, and NixOS module is included:

```bash
nix develop
nix build .#epubs2dirs
./result/bin/epubs2dirs --help
nix run .# -- --help
```

The devshell provides `cargo`, `rustc`, `rustfmt`, `clippy`,
`rust-analyzer`, `nixfmt`, and `RUST_SRC_PATH`. Nix flakes only see files
tracked by Git; commit or `git add` new files before `nix build`.

### NixOS module

```nix
{
  inputs.epubs2dirs.url = "github:OWNER/epubs2dirs";

  outputs = { self, nixpkgs, epubs2dirs, ... }: {
    nixosConfigurations.host = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        epubs2dirs.nixosModules.default
        {
          services.epubs2dirs = {
            enable = true;
            settings = {
              # Quote this path. A Nix path literal would copy the library
              # into the Nix store.
              root = "/srv/books";
              by_author = "By Author";
              author_dir_style = "heading-no-dates";
            };
          };
        }
      ];
    };
  };
}
```

The module accepts either typed `settings` or an existing `configFile`, but
not both:

```nix
services.epubs2dirs = {
  enable = true;
  configFile = ./epubs2dirs.toml;
};
```

When using `configFile`, keep `root` absolute in the TOML; a relative root
would resolve against `/etc/epubs2dirs`.

The selected configuration is installed at
`/etc/epubs2dirs/config.toml`. The service runs as the dedicated
`epubs2dirs` user. Its default group is `media`, matching a typical
`media:media` library; the module declares the configured group (except
`root`), merging with any existing definition. The library root must be
writable by that user/group (for example, group-writable when both are
`media`). A custom `user` must already exist; a custom `group` is declared by
the module.

The daily timer is enabled by default. Set `timer.enable = false` for a
single boot-time run, or adjust `timer.onCalendar`. The authority cache is
stored under `/var/cache/epubs2dirs/`.

Useful options:

```nix
services.epubs2dirs = {
  user = "epubs2dirs";
  group = "media";
  supplementaryGroups = [ "books" ];
  extraArgs = [ "--strict" ];
  timer.onCalendar = "*-*-* 03:30:00";
};
```

`extraArgs` is for runtime flags such as `--strict`, `--allow-empty`, and
`--allow-partial`; the TOML config only carries `root`, `by_author`, and
`author_dir_style`.

## Configuration

The default config file is `/etc/epubs2dirs/config.toml`. Override it with
`--config` or `EPUBS2DIRS_CONFIG`.

```toml
root = "/srv/books"

# Relative paths resolve under root.
by_author = "By Author"

# "heading-no-dates" (default) or "heading"
author_dir_style = "heading-no-dates"
```

CLI flags override the config file:

```bash
epubs2dirs --root /srv/books
epubs2dirs --root /srv/books --by-author "/srv/books/By Author"
epubs2dirs --root /srv/books --author-dir-style heading
epubs2dirs --root /srv/books --dry-run
epubs2dirs --root /srv/books --strict
```

- `--dry-run` reports planned changes without writing the output tree or the
  authority cache.
- `--strict` fails before apply if any supported book is unreadable or any
  author is unresolved/ambiguous. A readable book with no eligible author
  metadata goes under `Unknown Author` and is not itself a strict violation.
- `--allow-empty` permits a zero-book scan to prune an existing managed tree.
- `--allow-partial` permits apply when scanning was incomplete (for example,
  unreadable entries or deliberately skipped symlinked books/directories).
- `-v` / `-vv` increase log verbosity; `RUST_LOG` is also supported.
- Warnings are emitted on stderr and summarized on stdout.

## Behavior

- Scans regular `.epub`, `.pdf`, `.djvu`, and `.djv` files; source symlinks and
  hidden directories are skipped. Symlinked books/directories, unreadable
  entries, and per-file races mark the scan incomplete; apply refuses an
  incomplete scan unless `--allow-partial` is passed.
- Excludes every managed output root from scanning. Exclusions outside the
  library root are ignored with a warning.
- Refuses to prune an existing managed tree if the scan finds zero supported
  books, unless `--allow-empty` is passed.
- Reads EPUB 2 and EPUB 3 metadata with `rbook`, PDF Info metadata with
  `lopdf`, and DJVU metadata with `djvu-rs`.
- PDF and DJVU files with no usable title and no author metadata are skipped.
- Uses LC Suggest Service 2.0 (`id.loc.gov/authorities/names/suggest2`) with a
  local cache under `$XDG_CACHE_HOME/epubs2dirs/` (or `~/.cache`, or
  `/var/cache` for system services).
- Falls back to `file_as`, then the raw embedded author name, when LC has no
  confident match. Ambiguous matches without a clear LC usage leader are
  reported rather than guessed.
- Creates one flat directory per author and one symlink per eligible author
  per book. Books with no usable author metadata go under `Unknown Author`;
  PDF/DJVU files with no metadata at all are skipped.
- Requires the output directory to be empty or marked with
  `.epubs2dirs.json`; it refuses to manage an unmarked non-empty directory.
- Once the marker exists, every symlink under that root is considered managed
  and may be pruned if it is not in the current plan. Regular files are
  preserved, with a warning.

## dir2opds

Point `dir2opds` at a root that contains both the library and the generated
`By Author` tree. `dir2opds` resolves symlinks and enforces its trusted root;
if the generated tree and its targets are not under the same root, the linked
files may return 404. The default layout (`By Author` inside the library root)
is the safe choice. If you use the NixOS module, run `dir2opds` as a user that
can read the library and generated tree; adding it to the `media` group is the
usual arrangement.

The hidden `.epubs2dirs.json` marker is ignored by `dir2opds` with its default
`-hide-dot-files=true`.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

See [`DESIGN.md`](DESIGN.md) for the full design, matching rules, and future
genre/watch plans.

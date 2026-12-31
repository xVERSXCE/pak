# pak

**One CLI over open package sources. No other package manager required.**

Windows software installation in the Terminal is fragmented: winget, Scoop, Chocolatey, npm,
Yarn, Bun, pip, uv, cargo, conda, NuGet, pacman — twelve managers over
maybe seven actual sources (npm/Yarn/Bun share the npm registry, pip/uv
share PyPI), each with its own commands and its own opinions about your
`PATH`. pak is one small
Rust binary that talks to the open package sources directly instead of
driving twelve other managers.

## Why

- **Native source clients, not a frontend.** pak reads Scoop bucket
  manifests and the npm / PyPI / crates.io registries itself. Nothing else
  needs to be installed for pak to work.
- **PATH handled once.** pak keeps one shim folder (`~/.pak/shims`). Add it
  to `PATH` once; every install drops a shim there and just works.
- **Updates you control.** `pak outdated` shows what needs updating before
  anything changes. Pin a package (for example Python 3.11) and `pak update`
  leaves it alone for as long as you say.
- **Self-updating.** `pak update pak` pulls the latest GitHub release,
  and swaps the binary in place only if it matches the release's
  `<asset>.sha256` (no checksum file, no update).
- **Verified downloads.** When a manifest provides a SHA-256 hash, pak
  checks the artifact before installing and refuses on mismatch.

## Commands

```text
pak doctor                          sources, installed packages, pins
pak setup-path                      add the shim folder to PATH (once)
pak search <pkg>                    search Scoop, Homebrew, npm, PyPI, crates.io
pak install <pkg> [--dry-run]       native install from a Scoop manifest
pak uninstall <pkg>
pak outdated                        what needs updating, pak itself first (pins marked)
pak update [pkg] [--except <pkg>]   update, respecting pins and exclusions
pak update pak                      self-update from GitHub Releases
pak pin <pkg>[@version]             exclude a package from updates
pak unpin <pkg>
pak pins
pak source list | remove <url>       custom sources are not supported yet
```

## Build

```sh
cargo build --release
cargo test
```

The binary lands in `target/release/pak` (`pak.exe` on Windows).
Set `PAK_HOME` to override the default `~/.pak` config/shim directory.

## Status

Early prototype (v0.2), private while being tested.

Working today:

- Search across Scoop Main/Extras buckets, Homebrew formulae/casks, npm, PyPI and crates.io
- Native install of portable Scoop-manifest artifacts with hash verification,
  extraction and shims (.zip and single .exe/.bat/.cmd only; packages that
  need an installer or another archive format are refused)
- Outdated/update with pins and per-run exclusions
- Self-update from GitHub Releases (`pak update pak`)

Not yet:

- winget-pkgs manifest installs
- Native npm tarball / PyPI wheel / crates.io installs (search only)
- conda channel and NuGet feed installs
- Interpreting Scoop PowerShell install scripts

## Design notes

- Sources are open and forkable (Scoop buckets, winget-pkgs, public
  registries), so no single source shutting down kills pak — it loses that
  catalog. Custom/mirror source URLs are not supported yet.
- Installed packages and shims keep working even if a source disappears;
  only search, new installs and updates depend on sources being reachable.
- Hash verification protects integrity; availability is handled by multiple
  sources and mirrors, not by trust in one URL.

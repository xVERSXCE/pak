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
  and swaps the binary in place only if the release is newer and signed with
  the pinned key (see Releasing).
- **Verified downloads.** pak checks each package download against the SHA-256
  in its manifest and refuses on mismatch. A manifest without a hash is
  installed with a warning, because there is nothing to check it against.

## Install (Windows, no admin)

With Windows PowerShell 5.1 or PowerShell 7, from a clone or download of this repo:

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1          # latest GitHub release
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Local   # pak.exe next to the script, or cargo build
```

The script puts `pak.exe` into `%USERPROFILE%\.pak\bin` and adds that folder to
your user PATH. It leaves other entries as they are (including `%VAR%`) and is
safe to run again. Then open a new terminal and run `pak setup-path` once.

A release is installed only if its manifest carries a valid Ed25519 signature
from the key pinned in the script, the hash matches, and it is not older than the
installed pak or the script's minimum version. To check the signature the script
downloads BouncyCastle.Cryptography 2.7.0 from nuget.org (hashes pinned, loaded
in memory only, nothing installed). `-Local` installs your own build and
checks no signature.

**Uninstall:** `powershell -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall`
removes pak and its PATH entries. A folder that still holds other files (or, for
the shim folder, package commands) stays on PATH. Installed packages stay; to
remove those too, `pak uninstall` them before removing pak, then delete
`%USERPROFILE%\.pak`.

## Commands

```text
pak doctor                          sources, installed packages, pins
pak setup-path                      add the shim folder to PATH (once)
pak search <pkg>                    search Scoop, winget, Homebrew, npm, PyPI, crates.io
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

Early prototype (v0.2).

Working today:

- Search across Scoop Main/Extras buckets, winget-pkgs, Homebrew formulae/casks, npm, PyPI and crates.io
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

## Releasing (maintainers and forks)

Only needed once, and by forks: create your signing key (you choose a passphrase; the encrypted key goes to
`%USERPROFILE%\.pak-signing\release.key` - back it up, never commit it):

```powershell
cargo run --release --manifest-path tools\pak-sign\Cargo.toml -- keygen
```

Put the printed public key into `RELEASE_KEY` in `src/release.rs` and
`$releaseKey` in `install.ps1`, and commit. For each release:

1. Raise `version` in `Cargo.toml` (`X.Y.Z`). If the release fixes a security
   problem, also raise the minimum version to it, in both places:
   `MINIMUM_VERSION` in `src/release.rs` and `$minimumVersion` in `install.ps1`.
   Older releases are then refused, and `cargo test` fails if the two differ.
2. Run `cargo test`, then `scripts\make-release.ps1` (asks for the passphrase).
3. Tag `v<version>` and attach the three files from `dist\`: the `.exe`, its
   `.release` and its `.release.sig` (not `.manifest`: Windows reads that name as a
   side-by-side manifest and will not start the exe).

**Forks** need their own key, pinned in both files as above, and must point pak
at their own repository in three places:

- `install.ps1`: the `-Repo` parameter default (`[string]$Repo = 'xVERSXCE/pak'`),
  or pass `-Repo owner/repo`. `-Repo` only says where to look; the trust anchor
  is the pinned `$releaseKey`.
- `pak self-update`: `--repo owner/repo` once. It is saved in the pak config
  (`self_repo`). `PAK_REPO` is the fallback. Precedence: `--repo`, saved config, `PAK_REPO`.
- `src/release.rs`: `RELEASE_KEY` is compiled into the binary, so a fork must
  rebuild pak after pinning its key. Release files go to the fork's own GitHub release.

## License

pak is licensed under the GNU GPL version 3 only. Copyright (c) 2026 versxce. See `LICENSE`.

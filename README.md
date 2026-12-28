# pak (Rust)

One CLI over open package sources. **No other package manager required** —
pak reads the sources directly instead of driving winget/Scoop/etc.:

- Scoop bucket manifests (Main + Extras) — native install: download,
  SHA-256 verify, extract, shim. Scoop is Unlicense/MIT.
- winget-pkgs manifests are MIT; npm / PyPI / crates.io registries are
  public APIs. Search covers all of them today; native install currently
  covers Scoop-manifest packages (portable zips), the rest is roadmap.

    pak doctor | setup-path     # shim folder on PATH, once
    pak search <pkg>
    pak install <pkg> [--dry-run]
    pak outdated
    pak pin python@3.11         # excluded from updates
    pak update [pkg] [--except x]
    pak source add <url>        # custom repo URLs, pacman.conf style
    pak uninstall <pkg>

Every install drops a shim into `~/.pak/shims`, the single PATH entry,
so "installed but command not found" stops happening.

Self-update: `pak update pak` (or `pak self-update --repo owner/repo` once)
checks GitHub Releases, downloads the matching OS/arch asset, verifies its
`.sha256` sibling when present, and swaps the binary in place.

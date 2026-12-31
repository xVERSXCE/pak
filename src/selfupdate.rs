//! Self-update from GitHub Releases. A binary is only installed if the
//! release ships `<asset>.sha256` and the download matches it.
use crate::config;
use crate::files::valid_name;
use crate::install::sha256_hex;
use crate::net::{self, Fetch};
use std::fs;
use std::path::Path;

pub fn asset_matches(name: &str) -> bool {
    let n = name.to_lowercase();
    // On Windows the download replaces pak.exe, so only the exact name counts.
    if cfg!(windows) {
        let arch = if cfg!(target_arch = "x86_64") { "x86_64" } else { "aarch64" };
        return n == format!("pak-windows-{arch}.exe");
    }
    let os_ok = if cfg!(target_os = "macos") { n.contains("macos") || n.contains("darwin") }
        else { n.contains("linux") };
    let arch_ok = if cfg!(target_arch = "x86_64") { n.contains("x86_64") || n.contains("x64") || n.contains("amd64") }
        else { n.contains("arm64") || n.contains("aarch64") };
    let packed = [".sha256", ".txt", ".zip", ".gz", ".xz", ".tar", ".deb", ".rpm", ".dmg", ".pkg"];
    os_ok && arch_ok && !packed.iter().any(|e| n.ends_with(e))
}

pub fn release_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{repo}/releases/latest")
}

/// Ok(()) means: nothing to report as an error.
pub fn self_update(home: &Path, fetch: Fetch, repo_arg: Option<&str>, dry: bool,
                   current: &str, exe: &Path) -> Result<(), String>
{
    let mut cfg = config::load(home)?;
    let repo = repo_arg.map(str::to_string).or_else(|| cfg.self_repo.clone())
        .or_else(|| std::env::var("PAK_REPO").ok())
        .ok_or("set your GitHub repo once:  pak self-update --repo <owner>/<repo>")?;
    if !repo.split_once('/').is_some_and(|(o, r)| valid_name(o) && valid_name(r)) {
        return Err(format!("'{repo}' is not an owner/repo name"));
    }
    if repo_arg.is_some() && !dry {
        cfg.self_repo = Some(repo.clone());
        config::save(home, &cfg)?;
    }
    println!("pak: checking {repo} (current v{current})");
    let rel = net::json(fetch, &release_url(&repo)).map_err(|e| format!("{repo}: {e}"))?;
    let tag = rel["tag_name"].as_str().ok_or("release has no tag")?;
    if tag.trim_start_matches('v') == current {
        println!("pak: already current (v{current})");
        return Ok(());
    }
    let assets = rel["assets"].as_array().cloned().unwrap_or_default();
    let asset = assets.iter().find(|a| asset_matches(a["name"].as_str().unwrap_or("")))
        .ok_or_else(|| format!("release {tag} has no asset for this OS/arch"))?;
    let name = asset["name"].as_str().unwrap_or("");
    let dl = asset["browser_download_url"].as_str().unwrap_or("");
    println!("pak: v{current} -> {tag}  ({name})");
    let sum_url = assets.iter()
        .find(|a| a["name"].as_str() == Some(&format!("{name}.sha256")))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or_else(|| format!("release {tag} has no {name}.sha256 - refusing to install"))?;
    if dry {
        println!("pak: dry-run - would download {dl}. Nothing installed.");
        return Ok(());
    }
    let sum = net::text(fetch, sum_url)
        .map_err(|e| format!("cannot load {name}.sha256 ({e}) - refusing to install"))?;
    let expected = sum.trim_start_matches('\u{feff}').split_whitespace().next()
        .unwrap_or("").to_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("{name}.sha256 holds no SHA-256 - refusing to install"));
    }
    let bytes = fetch(dl).map_err(|e| format!("download failed: {e}"))?;
    if sha256_hex(&bytes) != expected {
        return Err("SHA-256 mismatch - refusing to install".into());
    }
    println!("pak: SHA-256 verified");
    let staging = exe.with_extension("new");
    fs::write(&staging, &bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staging, fs::Permissions::from_mode(0o755)); }
    // Windows cannot overwrite a running exe: move old aside, move new in.
    let old = exe.with_extension("old");
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|e| format!("could not replace binary: {e}"))?;
    if let Err(e) = fs::rename(&staging, exe) {
        if fs::rename(&old, exe).is_err() {
            return Err(format!("could not replace binary: {e}. The old one is at {} - rename \
                                it back by hand.", old.display()));
        }
        return Err(format!("could not replace binary: {e}"));
    }
    println!("pak: updated to {tag}. Old binary kept at {} until next run.", old.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::TempHome;
    use crate::net::tests::fake;

    const ASSET: &str = if cfg!(windows) { "pak-windows-x86_64.exe" } else { "pak-linux-x86_64" };

    fn release(sum: Option<Option<&str>>) -> Vec<(String, Vec<u8>)> {
        let mut assets = format!(r#"{{"name":"{ASSET}","browser_download_url":"https://x/bin"}}"#);
        if sum.is_some() {
            assets += &format!(r#",{{"name":"{ASSET}.sha256","browser_download_url":"https://x/sum"}}"#);
        }
        let mut pages = vec![
            (release_url("o/r"), format!(r#"{{"tag_name":"v9","assets":[{assets}]}}"#).into_bytes()),
            ("https://x/bin".to_string(), b"new".to_vec())];
        if let Some(Some(s)) = sum { pages.push(("https://x/sum".into(), s.as_bytes().to_vec())); }
        pages
    }
    /// Runs against a stand-in "pak.exe"; returns (result, its content).
    fn run(sum: Option<Option<&str>>, dry: bool) -> (Result<(), String>, String) {
        let h = TempHome::new();
        let exe = h.0.join("pak.exe");
        fs::write(&exe, "old").unwrap();
        let r = self_update(&h.0, &fake(release(sum)), Some("o/r"), dry, "1", &exe);
        (r, fs::read_to_string(&exe).unwrap())
    }

    #[test] fn unverified_binary_is_never_installed() {
        let wrong = "0".repeat(64);
        // no .sha256 asset, unloadable asset, junk content, wrong hash
        for sum in [None, Some(None), Some(Some("junk")), Some(Some(wrong.as_str()))] {
            let (r, exe) = run(sum, false);
            assert!(r.is_err(), "{sum:?}");
            assert_eq!(exe, "old", "{sum:?}");
        }
    }
    #[test] fn verified_binary_is_installed() {
        let good = format!("{}  {ASSET}", sha256_hex(b"new"));
        let (r, exe) = run(Some(Some(&good)), false);
        r.unwrap();
        assert_eq!(exe, "new");
    }
    #[test] fn bug13_dry_run_saves_nothing() {
        let h = TempHome::new();
        let exe = h.0.join("pak.exe");
        fs::write(&exe, "old").unwrap();
        self_update(&h.0, &fake(release(Some(None))), Some("o/r"), true, "1", &exe).unwrap();
        assert!(!h.0.join("config.json").exists());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }
    #[test] fn asset_selection() {
        assert!(asset_matches(ASSET));
        assert!(!asset_matches("pak-linux-x86_64.sha256"));
        assert!(!asset_matches("pak-windows-x86_64.zip"));
        assert!(!asset_matches("pak-linux-x86_64.tar.gz"));
    }
}

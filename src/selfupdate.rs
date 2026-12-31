//! Self-update from GitHub Releases. A binary is installed only if a manifest
//! signed with the pinned key names it, its hash matches and it is newer.
use crate::config;
use crate::files::valid_name;
use crate::install::sha256_hex;
use crate::net::{self, Fetch};
use crate::release::{self, parse_version};
use std::fs;
use std::path::Path;

/// The one release file this build accepts, e.g. pak-windows-x86_64.exe.
pub fn asset_name() -> String {
    use std::env::consts::{ARCH, EXE_SUFFIX, OS};
    format!("pak-{OS}-{ARCH}{EXE_SUFFIX}")
}

pub fn release_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{repo}/releases/latest")
}

/// `key` is release::RELEASE_KEY in real use; tests pass a throwaway key.
/// `--repo` only says where to look, never whom to trust.
pub fn self_update(home: &Path, fetch: Fetch, repo_arg: Option<&str>, dry: bool,
                   current: &str, exe: &Path, key: &str) -> Result<(), String>
{
    if key.is_empty() { return Err(release::NOT_PINNED.into()); }
    let cfg = config::load(home)?;
    let repo = repo_arg.map(str::to_string).or_else(|| cfg.self_repo.clone())
        .or_else(|| std::env::var("PAK_REPO").ok())
        .ok_or("set your GitHub repo once:  pak self-update --repo <owner>/<repo>")?;
    if !repo.split_once('/').is_some_and(|(o, r)| valid_name(o) && valid_name(r)) {
        return Err(format!("'{repo}' is not an owner/repo name"));
    }
    println!("pak: checking {repo} (current v{current})");
    let rel = net::json(fetch, &release_url(&repo)).map_err(|e| format!("{repo}: {e}"))?;
    let assets = rel["assets"].as_array().cloned().unwrap_or_default();
    let url = |name: &str| assets.iter().find(|a| a["name"].as_str() == Some(name))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or_else(|| format!("the release has no {name} - refusing to install"));
    let asset = asset_name();
    let (download, manifest_url, sig_url) = (url(&asset)?, url(&format!("{asset}.manifest"))?,
                                             url(&format!("{asset}.manifest.sig"))?);
    let load = |u: &str| fetch(u).map_err(|e| format!("download failed: {e}"));
    let manifest = release::verify(key, &load(manifest_url)?, &load(sig_url)?, &asset)?;
    if Some(manifest.version) < parse_version(release::MINIMUM_VERSION) {
        return Err(format!("the release is v{}, older than the minimum v{} - refusing to install",
                           manifest.version_text, release::MINIMUM_VERSION));
    }

    let installed = parse_version(current)
        .ok_or_else(|| format!("cannot compare with version '{current}'"))?;
    let new = &manifest.version_text;
    if manifest.version == installed {
        println!("pak: already current (v{current})");
        if !dry { remember(home, cfg, repo_arg); }
        return Ok(());
    }
    if manifest.version < installed {
        return Err(format!("the release is v{new}, older than v{current} - refusing to install"));
    }
    println!("pak: v{current} -> v{new}  ({asset}, signature verified)");
    if dry {
        println!("pak: dry-run - would download {download}. Nothing installed.");
        return Ok(());
    }
    let bytes = load(download)?;
    if sha256_hex(&bytes) != manifest.sha256 {
        return Err("SHA-256 mismatch - refusing to install".into());
    }
    let staging = exe.with_extension("new");
    let old = exe.with_extension("old");
    if let Err(e) = swap_in(&bytes, &staging, exe, &old) {
        let _ = fs::remove_file(&staging);
        return Err(e);
    }
    println!("pak: updated to v{new}. The old binary is kept at {} until the next update.",
             old.display());
    remember(home, cfg, repo_arg);
    Ok(())
}

/// Saves --repo, only once its release was current or has been installed: a mirror
/// replaying an older signed release or serving a wrong file is not kept.
fn remember(home: &Path, mut cfg: config::Config, repo_arg: Option<&str>) {
    let Some(repo) = repo_arg else { return };
    cfg.self_repo = Some(repo.to_string());
    if let Err(e) = config::save(home, &cfg) { println!("pak: warning - repo not saved: {e}"); }
}

/// Windows cannot overwrite a running exe: move the old one aside, move the new one in.
fn swap_in(bytes: &[u8], staging: &Path, exe: &Path, old: &Path) -> Result<(), String> {
    fs::write(staging, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(staging, fs::Permissions::from_mode(0o755)); }
    let _ = fs::remove_file(old);
    fs::rename(exe, old).map_err(|e| format!("could not replace binary: {e}"))?;
    if let Err(e) = fs::rename(staging, exe) {
        if fs::rename(old, exe).is_err() {
            return Err(format!("could not replace binary: {e}. The old one is at {} - rename \
                                it back by hand.", old.display()));
        }
        return Err(format!("could not replace binary: {e}"));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::TempHome;
    use crate::net::tests::fake;
    use ed25519_dalek::{Signer, SigningKey};

    fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
    /// Throwaway keys, derived from a fixed byte.
    fn signer(n: u8) -> SigningKey { SigningKey::from_bytes(&[n; 32]) }
    fn public(n: u8) -> String { hex(signer(n).verifying_key().as_bytes()) }

    struct Rel { manifest: String, sig: Option<String>, exe: &'static [u8] }
    fn signed(manifest: String) -> Rel {
        let sig = hex(&signer(1).sign(manifest.as_bytes()).to_bytes());
        Rel { manifest, sig: Some(sig), exe: b"new" }
    }
    fn good(version: &str) -> Rel {
        signed(release::render(version, &asset_name(), &sha256_hex(b"new")))
    }
    fn pages(r: &Rel, extra_asset: &str) -> Vec<(String, Vec<u8>)> {
        let a = asset_name();
        let mut files = vec![(a.clone(), r.exe.to_vec()),
                             (format!("{a}.manifest"), r.manifest.clone().into_bytes())];
        if let Some(s) = &r.sig { files.push((format!("{a}.manifest.sig"), s.clone().into_bytes())); }
        if !extra_asset.is_empty() { files.push((extra_asset.into(), sha256_hex(r.exe).into_bytes())); }
        let list: Vec<String> = files.iter().map(|(n, _)|
            format!(r#"{{"name":"{n}","browser_download_url":"https://x/{n}"}}"#)).collect();
        let mut pages = vec![(release_url("o/r"),
            format!(r#"{{"tag_name":"v99","assets":[{}]}}"#, list.join(",")).into_bytes())];
        pages.extend(files.into_iter().map(|(n, b)| (format!("https://x/{n}"), b)));
        pages
    }
    /// Runs against a stand-in "pak.exe"; returns (result, its content).
    fn run(pages: Vec<(String, Vec<u8>)>, current: &str, key: &str, dry: bool)
        -> (Result<(), String>, String)
    {
        let h = TempHome::new();
        let exe = h.0.join("pak.exe");
        fs::write(&exe, "old").unwrap();
        let r = self_update(&h.0, &fake(pages), Some("o/r"), dry, current, &exe, key);
        assert!(!exe.with_extension("new").exists());
        if dry { assert!(!h.0.join("config.json").exists()); }
        (r, fs::read_to_string(&exe).unwrap())
    }
    fn refused(r: Rel, current: &str, why: &str) {
        let (res, exe) = run(pages(&r, ""), current, &public(1), false);
        let err = res.expect_err(why);
        assert!(err.contains(why), "expected '{why}', got '{err}'");
        assert_eq!(exe, "old", "{why}");
    }

    #[test] fn signed_newer_release_is_installed() {
        let (r, exe) = run(pages(&good("0.10.0"), ""), "0.9.0", &public(1), false); // numeric
        r.unwrap();
        assert_eq!(exe, "new");
    }
    #[test] fn unsigned_releases_are_refused() {
        let mut r = good("2.0.0"); r.sig = None;
        refused(r, "1.0.0", ".manifest.sig");
        // Only a plain checksum file, as older releases had: no fallback.
        let a = asset_name();
        let p = pages(&good("2.0.0"), &format!("{a}.sha256")).into_iter()
            .map(|(u, b)| if u == release_url("o/r") {
                (u, String::from_utf8(b).unwrap().replace(".manifest", ".other").into_bytes())
            } else { (u, b) }).collect();
        let (res, exe) = run(p, "1.0.0", &public(1), false);
        assert!(res.is_err() && exe == "old");
    }
    #[test] fn bad_signatures_are_refused() {
        let mut r = good("2.0.0"); r.manifest = r.manifest.replace("2.0.0", "3.0.0");
        refused(r, "1.0.0", "signature");
        for sig in ["", "junk", &"0".repeat(128)] {
            let mut r = good("2.0.0"); r.sig = Some(sig.into());
            refused(r, "1.0.0", "signature");
        }
        // A correctly signed release under somebody else's key, via --repo.
        let (res, exe) = run(pages(&good("2.0.0"), ""), "1.0.0", &public(2), false);
        assert!(res.unwrap_err().contains("signature") && exe == "old");
    }
    #[test] fn a_repo_that_replays_or_corrupts_is_not_remembered() {
        let mut bad = good("2.0.0"); bad.exe = b"evil";
        for (release, dry) in [(good("0.9.0"), false), (bad, false), (good("2.0.0"), true)] {
            let h = TempHome::new();
            let exe = h.0.join("pak.exe");
            fs::write(&exe, "old").unwrap();
            let _ = self_update(&h.0, &fake(pages(&release, "")), Some("o/r"), dry,
                                "1.0.0", &exe, &public(1));
            assert!(config::load(&h.0).unwrap().self_repo.is_none());
        }
        // Being current is a success, so that one is remembered.
        let h = TempHome::new();
        self_update(&h.0, &fake(pages(&good("1.0.0"), "")), Some("o/r"), false,
                    "1.0.0", &h.0.join("pak.exe"), &public(1)).unwrap();
        assert!(config::load(&h.0).unwrap().self_repo.is_some());
    }
    #[test] fn hash_mismatch_is_refused() {
        let mut r = good("2.0.0"); r.exe = b"evil";
        refused(r, "1.0.0", "SHA-256 mismatch");
    }
    #[test] fn wrong_product_asset_or_form_is_refused() {
        let (a, h) = (asset_name(), sha256_hex(b"new"));
        let m = release::render("2.0.0", &a, &h);
        refused(signed(m.replace("product=pak", "product=other")), "1.0.0", "another product");
        refused(signed(release::render("2.0.0", "pak-other", &h)), "1.0.0", "manifest is not for");
        refused(signed(m.replace('\n', "\r\n")), "1.0.0", "another product");
        for broken in [m.clone() + "extra=1\n", m.trim_end().to_string(),
                       release::render("2.0", &a, &h), release::render("2.0.0-rc1", &a, &h),
                       release::render("02.0.0", &a, &h), release::render("2.0.0", &a, "abc")] {
            refused(signed(broken), "1.0.0", "malformed");
        }
    }
    #[test] fn older_releases_are_refused_and_equal_ones_ignored() {
        refused(good("0.9.0"), "0.10.0", "older than");
        let (r, exe) = run(pages(&good("1.0.0"), ""), "1.0.0", &public(1), false);
        assert!(r.is_ok() && exe == "old");
    }
    #[test] fn unpinned_key_fails_closed() {
        let (r, exe) = run(pages(&good("2.0.0"), ""), "1.0.0", "", false);
        assert!(r.unwrap_err().contains("no release key is pinned") && exe == "old");
    }
    #[test] fn bug13_dry_run_saves_and_installs_nothing() {
        let (r, exe) = run(pages(&good("2.0.0"), ""), "1.0.0", &public(1), true);
        assert!(r.is_ok() && exe == "old");
    }
    #[test] fn installer_pins_the_same_key_and_minimum() {
        let script = include_str!("../install.ps1");
        assert!(script.contains(&format!("\n$releaseKey = '{}'", release::RELEASE_KEY)));
        let min = script.split("\n$minimumVersion = '").nth(1).unwrap().split('\'').next().unwrap();
        assert_eq!(min, release::MINIMUM_VERSION);
        assert!(parse_version(min).unwrap() <= parse_version(env!("CARGO_PKG_VERSION")).unwrap());
    }
    #[test] fn releases_below_the_floor_are_refused() {
        refused(good("0.2.0"), "0.1.0", "older than the minimum");
        // Such a repository is not remembered either.
        let h = TempHome::new();
        let r = self_update(&h.0, &fake(pages(&good("0.2.0"), "")), Some("o/r"), false,
                            "0.1.0", &h.0.join("pak.exe"), &public(1));
        assert!(r.is_err());
        assert!(config::load(&h.0).unwrap().self_repo.is_none());
    }
    #[test] fn a_failed_swap_leaves_no_staging_file() {
        let h = TempHome::new();
        let exe = h.0.join("pak.exe");
        fs::write(&exe, "old").unwrap();
        // A folder in the way of pak.old makes the first rename fail.
        fs::create_dir_all(h.0.join("pak.old/in-the-way")).unwrap();
        let r = self_update(&h.0, &fake(pages(&good("2.0.0"), "")), Some("o/r"), false,
                            "1.0.0", &exe, &public(1));
        assert!(r.unwrap_err().contains("could not replace binary"));
        assert!(!exe.with_extension("new").exists());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }
    #[test] fn repo_is_saved_only_after_verification() {
        for (key, saved) in [(public(2), false), (public(1), true)] {
            let h = TempHome::new();
            let exe = h.0.join("pak.exe");
            fs::write(&exe, "old").unwrap();
            let r = self_update(&h.0, &fake(pages(&good("2.0.0"), "")), Some("o/r"), false,
                                "1.0.0", &exe, &key);
            assert_eq!(r.is_ok(), saved);
            assert_eq!(config::load(&h.0).unwrap().self_repo.is_some(), saved);
        }
    }
    /// The same file is run against the PowerShell verifier.
    #[test] fn ed25519_vectors() {
        let mut n = 0;
        for line in include_str!("../tests/ed25519-vectors.txt").lines() {
            let [label, key, msg, sig, expect] = line.split(' ').collect::<Vec<_>>()[..]
                else { panic!("{line}") };
            let bytes = |s: &str| -> Vec<u8> {
                if s == "-" { return vec![]; }
                (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
            };
            let got = match (<[u8; 32]>::try_from(bytes(key)), <[u8; 64]>::try_from(bytes(sig))) {
                (Ok(k), Ok(s)) => release::verify_signature(&k, &bytes(msg), &s),
                _ => false,
            };
            assert_eq!(got, expect == "ok", "{label}");
            n += 1;
        }
        assert!(n >= 40, "{n}");
    }
}

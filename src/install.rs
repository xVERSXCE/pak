//! Install and update. A package counts as installed only if every command
//! its manifest names is really there; otherwise nothing is kept.
use crate::config::{self, Config, Installed};
use crate::files::{self, check_name, safe_version, valid_name};
use crate::net::Fetch;
use crate::sources::{self, ScoopManifest};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new(); h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn extension(name: &str) -> String {
    Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}
/// What a `.cmd` shim can really start.
fn runnable(name: &str) -> bool { matches!(extension(name).as_str(), "exe" | "bat" | "cmd") }

/// Scoop renames a download with a "#/name" suffix; that name decides how
/// the file is treated.
fn artifact_name(url: &str) -> Result<String, String> {
    let (address, rename) = match url.split_once('#') {
        Some((a, f)) => (a, f.strip_prefix('/')),
        None => (url, None),
    };
    let name = rename.unwrap_or_else(|| {
        address.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or("")
    });
    if name.is_empty() || name.starts_with("..") || name.contains(['/', '\\', ':']) {
        return Err(format!("unusable file name in {url}"));
    }
    Ok(name.to_string())
}

/// The (program, command name) pairs of a manifest, refused if pak could
/// not create a working and contained shim for one of them.
fn wanted_bins(name: &str, m: &ScoopManifest) -> Result<Vec<(String, String)>, String> {
    let mut bins = m.bins();
    if bins.is_empty() { bins.push((format!("{name}.exe"), name.to_string())); }
    for (bin, alias) in &bins {
        let contained = Path::new(bin).components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !contained || !valid_name(alias) {
            return Err(format!("{name}: manifest has an unsafe command entry '{bin}' / '{alias}'"));
        }
        if !runnable(bin) {
            return Err(format!("{name}: pak cannot create a command for '{bin}' yet \
                                (only .exe, .bat, .cmd). Nothing installed."));
        }
    }
    Ok(bins)
}

fn extract_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = f.enclosed_name() else { continue };
        let out = dest.join(rel);
        if f.is_dir() { fs::create_dir_all(&out).map_err(|e| e.to_string())?; continue; }
        if let Some(parent) = out.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
        let mut w = fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut w).map_err(|e| e.to_string())?;
        #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out, fs::Permissions::from_mode(0o755)); }
    }
    Ok(())
}
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() { out.extend(walk(&p)); } else { out.push(p); }
        }
    }
    out
}
fn find_exe(dir: &Path, bin: &str) -> Option<PathBuf> {
    let direct = dir.join(bin);
    if direct.is_file() { return Some(direct); }
    let wanted = Path::new(bin).file_name()?.to_string_lossy().to_string();
    walk(dir).into_iter().find(|p| p.file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&wanted)))
}

/// Fills `staging` and returns where each command's program ended up,
/// relative to it.
fn unpack(staging: &Path, file: &str, bytes: &[u8], bins: &[(String, String)])
    -> Result<Vec<(PathBuf, String)>, String>
{
    fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    if extension(file) == "zip" {
        extract_zip(bytes, staging)?;
    } else {
        fs::write(staging.join(file), bytes).map_err(|e| e.to_string())?;
    }
    bins.iter().map(|(bin, alias)| find_exe(staging, bin)
        .and_then(|p| p.strip_prefix(staging).ok().map(Path::to_path_buf))
        .map(|p| (p, alias.clone()))
        .ok_or_else(|| format!("'{bin}' is not in the download. Nothing installed.")))
        .collect()
}

/// The paths (relative to the app folder) a manifest wants kept across updates.
/// Scoop writes them as "a", ["a","b"] or [["a","stored-as"]].
fn persisted(value: &serde_json::Value) -> Result<Vec<PathBuf>, String> {
    let items = match value { serde_json::Value::Array(a) => a.clone(), one => vec![one.clone()] };
    items.iter().map(|item| {
        let text = item.as_str().or_else(|| item[0].as_str()).unwrap_or("").replace('\\', "/");
        let path = PathBuf::from(&text);
        let contained = !text.is_empty() && !text.contains(':')
            && path.components().all(|c| matches!(c, Component::Normal(_)));
        if contained { Ok(path) } else { Err(format!("unsafe persist entry '{text}' in manifest")) }
    }).collect()
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
    } else {
        if let Some(parent) = to.parent() { fs::create_dir_all(parent)?; }
        fs::copy(from, to)?;
    }
    Ok(())
}

pub struct Outcome { pub version: String, pub source: String, pub notes: Vec<String> }

pub fn install(home: &Path, fetch: Fetch, name: &str, dry: bool) -> Result<Outcome, String> {
    check_name(name)?;
    let mut cfg = config::load(home)?;
    // Windows folders ignore case, so "Gron" and "gron" are one package.
    let name = cfg.installed.keys().find(|k| k.eq_ignore_ascii_case(name)).cloned()
        .unwrap_or_else(|| name.to_string());
    let name = name.as_str();
    let (src, m) = sources::scoop_manifest(fetch, name)?
        .ok_or_else(|| format!("'{name}' not in scoop buckets"))?;
    if !safe_version(&m.version) {
        return Err(format!("{name}: manifest has an unusable version '{}'", m.version));
    }
    if m.runs_installer() {
        return Err(format!("{name} needs its own installer, which pak cannot run yet. \
                            Nothing installed."));
    }
    let (url, hash) = m.artifact().ok_or("manifest has no artifact for this architecture")?;
    let file = artifact_name(&url)?;
    if extension(&file) != "zip" && !runnable(&file) {
        return Err(format!("{name}: pak cannot unpack '{file}' yet (only .zip, .exe, .bat, \
                            .cmd). Nothing installed."));
    }
    let bins = wanted_bins(name, &m)?;
    let package = files::package_dir(home, name);
    let dest = package.join(&m.version);
    let keeps_data = m.persist.is_some();
    let persist = match &m.persist { Some(v) => persisted(v)?, None => vec![] };
    let previous = cfg.installed.get(name).filter(|i| safe_version(&i.version))
        .map(|i| package.join(&i.version));
    println!("pak: {name} {} from {src}\n  {url}", m.version);
    let mut done = Outcome { version: m.version.clone(), source: src.clone(), notes: vec![] };
    if dry { return Ok(done); }
    if keeps_data && dest.exists() {
        return Err(format!("{name} {} is already there and stores its settings in that folder. \
                            Nothing changed (to start over: pak uninstall {name}).", m.version));
    }

    let bytes = fetch(&url).map_err(|e| format!("download failed: {e}"))?;
    match &hash {
        Some(expected) => {
            let expected = expected.trim_start_matches("sha256:").to_lowercase();
            let actual = sha256_hex(&bytes);
            if actual != expected {
                return Err(format!("SHA-256 mismatch!\n  expected {expected}\n  actual   {actual}"));
            }
            println!("pak: SHA-256 verified");
        }
        None => println!("pak: warning - manifest has no hash to verify"),
    }

    let staging = package.join(format!(".new-{}", m.version));
    // The folder being replaced is kept here until everything else succeeded.
    let aside = package.join(format!(".old-{}", m.version));
    let _ = fs::remove_dir_all(&staging);
    let had_dest = dest.exists();
    let placed = unpack(&staging, &file, &bytes, &bins).and_then(|found| {
        if let Some(previous) = &previous {
            for rel in persist.iter().filter(|rel| previous.join(rel).exists()) {
                copy_tree(&previous.join(rel), &staging.join(rel)).map_err(|e| format!(
                    "cannot carry over settings '{}' ({e}). Nothing changed.", rel.display()))?;
            }
        }
        if had_dest {
            files::remove_dir(&aside)?;
            fs::rename(&dest, &aside).map_err(|e| format!(
                "cannot replace {} ({e}). Close the program and try again.", dest.display()))?;
        }
        if let Err(e) = fs::rename(&staging, &dest) {
            if had_dest { let _ = fs::rename(&aside, &dest); }
            return Err(format!("cannot create {}: {e}", dest.display()));
        }
        Ok(found)
    });
    let found = match placed {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_dir(&package); // only succeeds if empty
            return Err(e);
        }
    };

    let shim_names: Vec<String> = found.iter().map(|(_, alias)| alias.clone()).collect();
    let current: Vec<PathBuf> = shim_names.iter().map(|a| files::shim_path(home, a)).collect();
    let before: Vec<Option<Vec<u8>>> = current.iter().map(|p| fs::read(p).ok()).collect();
    for (alias, path) in shim_names.iter().zip(&current) {
        if path.is_file() && !files::points_into(path, &package) {
            done.notes.push(format!("command '{alias}' belonged to something else and now starts {name}"));
        }
    }
    cfg.installed.insert(name.to_string(), Installed {
        version: m.version.clone(), source: src,
        dir: dest.to_string_lossy().to_string(), bins: shim_names });
    let committed = found.iter()
        .try_for_each(|(rel, alias)| {
            let shim = files::make_shim(home, alias, &dest.join(rel))?;
            println!("pak: shim -> {}", shim.display());
            Ok(())
        })
        .and_then(|()| config::save(home, &cfg));
    if let Err(e) = committed {
        for (path, content) in current.iter().zip(before) {
            match content {
                Some(c) => { let _ = fs::write(path, c); }
                None => { let _ = fs::remove_file(path); }
            }
        }
        let removed = files::remove_dir(&dest);
        if had_dest && (removed.is_err() || fs::rename(&aside, &dest).is_err()) {
            return Err(format!("{e}. The previous files are in {}", aside.display()));
        }
        let _ = fs::remove_dir(&package);
        return Err(format!("{e}. Nothing changed."));
    }

    // Commands the previous version had and this one does not.
    if let Ok(rd) = fs::read_dir(files::shims(home)) {
        for e in rd.flatten() {
            if !current.contains(&e.path()) && files::points_into(&e.path(), &package) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let old: Vec<PathBuf> = fs::read_dir(&package).map(|rd| rd.flatten().map(|e| e.path())
        .filter(|p| p.is_dir() && *p != dest).collect()).unwrap_or_default();
    for dir in old {
        if keeps_data && dir != aside {
            done.notes.push(format!("kept {} (settings were copied to the new version)", dir.display()));
        } else if let Err(e) = files::remove_dir(&dir) {
            done.notes.push(format!("old version not removed: {e}"));
        }
    }
    Ok(done)
}

/// What a pin means for a candidate version: no pin -> update freely;
/// pin without version -> never update; pin at a version -> update only
/// to exactly that version, never past it.
pub fn pin_blocks(cfg: &Config, name: &str, candidate: &str) -> Option<String> {
    match cfg.pins.get(name) {
        None => None,
        Some(None) => Some(format!("{name} pinned - skipping")),
        Some(Some(v)) if v != candidate =>
            Some(format!("{name} pinned at {v} - not updating to {candidate}")),
        Some(Some(_)) => None,
    }
}

pub fn run_install(home: &Path, fetch: Fetch, name: &str, dry: bool) -> i32 {
    match install(home, fetch, name, dry) {
        Ok(o) => {
            for n in &o.notes { println!("pak: {n}"); }
            if dry {
                println!("pak: dry-run - would install {name} {} from {}. Nothing installed.",
                         o.version, o.source);
            } else {
                println!("pak: {name} installed. New terminal if PATH was just set up.");
            }
            0
        }
        Err(e) => { eprintln!("pak: {e}"); 1 }
    }
}

/// Updates what is installed; it never installs something new.
pub fn update(home: &Path, fetch: Fetch, only: Option<&str>, except: &[String], dry: bool) -> i32 {
    let cfg = match config::load(home) {
        Ok(c) => c,
        Err(e) => { eprintln!("pak: {e}"); return 1; }
    };
    let names: Vec<String> = match only {
        Some(n) if !cfg.installed.contains_key(n) => {
            eprintln!("pak: {n} is not installed by pak (use: pak install {n})");
            return 1;
        }
        Some(n) => vec![n.to_string()],
        None => cfg.installed.keys().cloned().collect(),
    };
    let mut rc = 0;
    for name in names {
        if except.contains(&name) {
            println!("pak: {name} excluded - skipping"); continue;
        }
        let current = cfg.installed.get(&name).map(|i| i.version.as_str());
        match sources::scoop_manifest(fetch, &name) {
            Ok(Some((_, m))) if Some(m.version.as_str()) == current =>
                println!("pak: {name} {} already current", m.version),
            Ok(Some((_, m))) => match pin_blocks(&cfg, &name, &m.version) {
                Some(why) => println!("pak: {why}"),
                None => { rc |= run_install(home, fetch, &name, dry); }
            },
            Ok(None) => { println!("pak: {name} not found in sources"); rc = 1; }
            Err(e) => { eprintln!("pak: {name}: {e}"); rc = 1; }
        }
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::TempHome;
    use crate::net::tests::fake;
    use std::io::Write;

    fn zip_of(entries: &[&str]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for e in entries {
            w.start_file(*e, zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)).unwrap();
            w.write_all(b"x").unwrap();
        }
        w.finish().unwrap().into_inner()
    }
    /// A bucket with one package whose download is `body` at `url`.
    fn bucket(name: &str, version: &str, url: &str, body: Vec<u8>, extra: &str)
        -> Vec<(String, Vec<u8>)>
    {
        let manifest = format!(r#"{{"version":"{version}","url":"{url}","hash":"{}"{extra}}}"#,
                               sha256_hex(&body));
        vec![(format!("{}/{name}.json", sources::BUCKETS[0].1), manifest.into_bytes()),
             (url.to_string(), body)]
    }
    fn gron(version: &str, extra: &str) -> Vec<(String, Vec<u8>)> {
        bucket("gron", version, &format!("https://x/gron-{version}.zip"),
               zip_of(&["gron.exe"]), extra)
    }

    #[test] fn bug03_update_never_installs_a_missing_package() {
        let h = TempHome::new();
        assert_eq!(update(&h.0, &fake(gron("1", "")), Some("gron"), &[], false), 1);
        assert!(!files::package_dir(&h.0, "gron").exists());
        assert!(config::load(&h.0).unwrap().installed.is_empty());
    }
    #[test] fn bug04_unsupported_format_installs_nothing() {
        for url in ["https://x/7z.msi", "https://x/setup.exe#/dl.7z"] {
            let h = TempHome::new();
            let f = fake(bucket("7zip", "1", url, b"x".to_vec(), r#","bin":"7z.exe""#));
            for dry in [true, false] {
                assert!(install(&h.0, &f, "7zip", dry).err().unwrap().contains("cannot unpack"));
            }
            assert!(!files::package_dir(&h.0, "7zip").exists());
            assert!(config::load(&h.0).unwrap().installed.is_empty());
        }
    }
    #[test] fn bug04_missing_program_or_installer_is_a_failure() {
        for extra in [r#","bin":["gron.exe","nope.exe"]"#, r#","bin":"gron.ps1""#,
                      r#","installer":{"script":"x"}"#] {
            let h = TempHome::new();
            assert!(install(&h.0, &fake(gron("1", extra)), "gron", false).is_err(), "{extra}");
            assert!(!files::package_dir(&h.0, "gron").exists(), "{extra}");
            assert!(!files::shim_path(&h.0, "gron").exists(), "{extra}");
        }
    }
    #[test] fn bug04_failed_update_keeps_the_old_version() {
        let h = TempHome::new();
        install(&h.0, &fake(gron("1", "")), "gron", false).unwrap();
        let bad = fake(gron("2", r#","bin":"nope.exe""#));
        assert_eq!(update(&h.0, &bad, None, &[], false), 1);
        assert_eq!(config::load(&h.0).unwrap().installed["gron"].version, "1");
        assert!(files::package_dir(&h.0, "gron").join("1/gron.exe").exists());
        assert!(!files::package_dir(&h.0, "gron").join(".new-2").exists());
    }
    #[test] fn bug07_manifest_cannot_leave_the_package_folder() {
        let h = TempHome::new();
        for (version, extra) in [("..", ""), ("1", r#","bin":"..\\..\\x.exe""#),
                                 ("1", r#","bin":[["gron.exe","..\\x"]]"#)] {
            assert!(install(&h.0, &fake(gron(version, extra)), "gron", false).is_err(), "{extra}");
        }
        assert!(install(&h.0, &fake(vec![]), "../bucket/jq", false).err().unwrap()
            .contains("not a valid"));
    }
    #[test] fn bug08_update_removes_the_old_version_and_its_stale_shims() {
        let h = TempHome::new();
        let one = fake(bucket("gron", "1", "https://x/a.zip", zip_of(&["gron.exe", "old.exe"]),
                              r#","bin":["gron.exe","old.exe"]"#));
        install(&h.0, &one, "gron", false).unwrap();
        assert_eq!(update(&h.0, &fake(gron("2", "")), None, &[], false), 0);
        let package = files::package_dir(&h.0, "gron");
        assert!(!package.join("1").exists());
        assert!(package.join("2/gron.exe").exists());
        assert!(!files::shim_path(&h.0, "old").exists());
        assert!(files::points_into(&files::shim_path(&h.0, "gron"), &package.join("2")));
    }
    #[test] fn bug08_update_keeps_settings_of_persisting_apps() {
        let h = TempHome::new();
        install(&h.0, &fake(gron("1", r#","persist":"cfg""#)), "gron", false).unwrap();
        let package = files::package_dir(&h.0, "gron");
        fs::write(package.join("1/cfg"), "mine").unwrap();
        assert!(install(&h.0, &fake(gron("1", r#","persist":"cfg""#)), "gron", false).is_err());
        assert_eq!(update(&h.0, &fake(gron("2", r#","persist":"cfg""#)), None, &[], false), 0);
        assert_eq!(fs::read_to_string(package.join("1/cfg")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(package.join("2/cfg")).unwrap(), "mine");
    }
    #[test] fn failed_shim_or_save_rolls_back() {
        for version in ["2", "1"] { // an update and a reinstall of the same version
            let h = TempHome::new();
            install(&h.0, &fake(gron("1", "")), "gron", false).unwrap();
            let package = files::package_dir(&h.0, "gron");
            fs::write(package.join("1/marker"), "old").unwrap();
            let shim = fs::read(files::shim_path(&h.0, "gron")).unwrap();
            fs::create_dir_all(files::shim_path(&h.0, "extra")).unwrap(); // cannot be written
            let two = fake(bucket("gron", version, "https://x/b.zip",
                zip_of(&["gron.exe", "extra.exe"]), r#","bin":["gron.exe","extra.exe"]"#));
            assert!(install(&h.0, &two, "gron", false).is_err());
            assert_eq!(fs::read_to_string(package.join("1/marker")).unwrap(), "old");
            assert_eq!(fs::read(files::shim_path(&h.0, "gron")).unwrap(), shim);
            assert_eq!(config::load(&h.0).unwrap().installed["gron"].version, "1");
            assert_eq!(fs::read_dir(&package).unwrap().count(), 1, "{version}");
        }
    }
    #[test] fn names_differing_in_case_are_one_package() {
        let h = TempHome::new();
        install(&h.0, &fake(gron("1", "")), "gron", false).unwrap();
        install(&h.0, &fake(gron("2", "")), "gron", false).unwrap();
        // The bucket only knows "gron"; the stored name is what gets looked up.
        install(&h.0, &fake(gron("3", "")), "GRON", false).unwrap();
        let installed = config::load(&h.0).unwrap().installed;
        assert_eq!(installed.len(), 1);
        assert_eq!(installed["gron"].version, "3");
    }
    #[test] fn unusual_but_safe_versions_install() {
        let h = TempHome::new();
        let mut f = gron("1", "");
        f[0].1 = String::from_utf8(f[0].1.clone()).unwrap()
            .replace(r#""version":"1""#, r#""version":"1.0~rc 1,2""#).into_bytes();
        install(&h.0, &fake(f), "gron", false).unwrap();
    }
    #[test] fn dry_run_touches_nothing() {
        let h = TempHome::new();
        install(&h.0, &fake(gron("1", "")), "gron", true).unwrap();
        assert_eq!(fs::read_dir(&h.0).unwrap().count(), 0);
    }
    #[test] fn renamed_single_exe_installs() {
        let h = TempHome::new();
        let f = fake(bucket("jq", "1", "https://x/jq-windows-amd64.exe#/jq.exe", b"x".to_vec(),
                            r#","bin":"jq.exe""#));
        install(&h.0, &f, "jq", false).unwrap();
        assert!(files::shim_path(&h.0, "jq").exists());
    }
    #[test] fn sha256_known_vector() {
        assert_eq!(sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
    #[test] fn pin_version_is_evaluated() {
        let mut cfg = Config::default();
        assert!(pin_blocks(&cfg, "python", "3.13").is_none());
        cfg.pins.insert("python".into(), None);
        assert!(pin_blocks(&cfg, "python", "3.13").is_some());
        cfg.pins.insert("python".into(), Some("3.11.9".into()));
        assert!(pin_blocks(&cfg, "python", "3.13").is_some());
        assert!(pin_blocks(&cfg, "python", "3.11.9").is_none());
    }
}

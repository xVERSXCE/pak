//! Everything that creates or deletes files under PAK_HOME.
use crate::config;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Package names, versions and shim names become path components, so only
/// plain names are allowed: no separators, no "..", no leading dot.
pub fn valid_name(s: &str) -> bool {
    !reserved(s) && !s.is_empty() && !s.starts_with('.') && !s.starts_with('-') && !s.ends_with('.')
        && !s.contains("..")
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}
/// Device names Windows treats specially, with or without an extension.
fn reserved(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| ('1'..='9').contains(&c)))
}
/// Versions are freer than names: anything that is one harmless folder name.
/// '%' is excluded because shims are batch files.
pub fn safe_version(s: &str) -> bool {
    !s.is_empty() && !reserved(s) && !s.starts_with('.') && !s.ends_with(['.', ' '])
        && !s.contains("..")
        && !s.chars().any(|c| c.is_control() || "/\\:*?\"<>|%".contains(c))
}
pub fn check_name(s: &str) -> Result<(), String> {
    if valid_name(s) { Ok(()) } else { Err(format!("'{s}' is not a valid package name")) }
}

pub fn shims(home: &Path) -> PathBuf { home.join("shims") }
pub fn package_dir(home: &Path, name: &str) -> PathBuf { home.join("apps").join(name) }
pub fn shim_path(home: &Path, alias: &str) -> PathBuf {
    // Only a program extension is dropped: "python3.11" stays "python3.11".
    let stem = match alias.rsplit_once('.') {
        Some((s, e)) if ["exe", "cmd", "bat"].iter().any(|x| e.eq_ignore_ascii_case(x)) => s,
        _ => alias,
    };
    shims(home).join(if cfg!(windows) { format!("{stem}.cmd") } else { stem.to_string() })
}

fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if cfg!(windows) { s.replace('/', "\\").to_lowercase() } else { s }
}

/// True if the shim starts a program inside `dir`. A shim that points
/// anywhere else belongs to someone else.
pub fn points_into(shim: &Path, dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(shim) else { return false };
    let Some(target) = text.split('"').nth(1) else { return false };
    let mut prefix = norm(dir);
    prefix.push(std::path::MAIN_SEPARATOR);
    let target = norm(Path::new(target));
    target.strip_prefix(&prefix).is_some_and(|rest| !rest.contains(".."))
}

pub fn make_shim(home: &Path, alias: &str, target: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(shims(home)).map_err(|e| e.to_string())?;
    let shim = shim_path(home, alias);
    let body = if cfg!(windows) {
        format!("@echo off\r\n\"{}\" %*\r\n", target.display())
    } else {
        format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", target.display())
    };
    fs::write(&shim, body).map_err(|e| e.to_string())?;
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?; }
    Ok(shim)
}

/// Deletes a directory completely or reports why not. The rename
/// comes first: Windows refuses it while a file inside is open, so in that
/// case nothing has been deleted yet.
pub fn remove_dir(dir: &Path) -> Result<(), String> {
    let mut trash_name = std::ffi::OsString::from(".removing-");
    trash_name.push(dir.file_name().unwrap_or_default());
    let trash = dir.with_file_name(trash_name);
    // Left over from a removal that failed halfway.
    if trash.exists() {
        fs::remove_dir_all(&trash).map_err(|e| format!(
            "could not delete {} ({e}). Close the program and try again.", trash.display()))?;
    }
    if !dir.exists() { return Ok(()); }
    fs::rename(dir, &trash).map_err(|e| format!(
        "cannot remove {} ({e}). Close the program and try again.", dir.display()))?;
    if let Err(e) = fs::remove_dir_all(&trash) {
        let _ = fs::rename(&trash, dir);
        return Err(format!("could not delete everything in {} ({e}). Close the program \
                            and try again.", dir.display()));
    }
    Ok(())
}

pub fn uninstall(home: &Path, pkg: &str) -> Result<String, String> {
    let mut cfg = config::load(home)?;
    let Some(inst) = cfg.installed.get(pkg).cloned() else {
        return Err(format!("{pkg} is not installed by pak"));
    };
    let mut note = String::new();
    // Entries written by older versions may hold names with path parts;
    // their files are left alone rather than deleted on a guess.
    let dir = if valid_name(pkg) {
        let dir = package_dir(home, pkg);
        remove_dir(&dir)?;
        dir
    } else {
        note = format!("\n  its files were not deleted, remove by hand: {}", inst.dir);
        PathBuf::from(&inst.dir)
    };
    // A stored folder outside apps/ is never used to decide which shims go.
    let apps = norm(&home.join("apps")) + std::path::MAIN_SEPARATOR_STR;
    if norm(&dir).starts_with(&apps) && !dir.components().any(|c| c == Component::ParentDir) {
        if let Ok(rd) = fs::read_dir(shims(home)) {
            for e in rd.flatten() {
                if !points_into(&e.path(), &dir) { continue; }
                // The files are gone already, so the entry must go as well.
                if let Err(err) = fs::remove_file(e.path()) {
                    note += &format!("\n  remove by hand: {} ({err})", e.path().display());
                }
            }
        }
    }
    cfg.installed.remove(pkg);
    config::save(home, &cfg)?;
    Ok(format!("{pkg} removed{note}"))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::{tests::TempHome, Config, Installed};

    pub fn seed(home: &Path, name: &str, version: &str, bins: &[&str]) -> PathBuf {
        let dir = package_dir(home, name).join(version);
        fs::create_dir_all(&dir).unwrap();
        for b in bins {
            let exe = dir.join(format!("{b}.exe"));
            fs::write(&exe, "x").unwrap();
            make_shim(home, b, &exe).unwrap();
        }
        let mut cfg = config::load(home).unwrap();
        cfg.installed.insert(name.into(), Installed {
            version: version.into(), source: "test".into(),
            dir: dir.to_string_lossy().into(), bins: bins.iter().map(|s| s.to_string()).collect() });
        config::save(home, &cfg).unwrap();
        dir
    }

    #[cfg(windows)]
    #[test] fn bug06_locked_file_keeps_package_and_reports() {
        use std::os::windows::fs::OpenOptionsExt;
        let h = TempHome::new();
        let dir = seed(&h.0, "gron", "1", &["gron"]);
        let lock = fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("gron.exe")).unwrap();
        assert!(uninstall(&h.0, "gron").is_err());
        assert!(dir.join("gron.exe").exists());
        assert!(shim_path(&h.0, "gron").exists());
        assert!(config::load(&h.0).unwrap().installed.contains_key("gron"));
        drop(lock);
        uninstall(&h.0, "gron").unwrap();
        assert!(!package_dir(&h.0, "gron").exists());
    }
    #[test] fn bug07_path_like_names_are_rejected() {
        for n in ["../bucket/jq", "..\\x", "a/b", ".hidden", "a..b", "", "C:x"] {
            assert!(check_name(n).is_err(), "{n}");
        }
        for n in ["jq", "7zip", "python3.11", "g++", "dos2unix", "oh-my-posh"] {
            assert!(check_name(n).is_ok(), "{n}");
        }
    }
    #[test] fn bug07_old_traversal_entry_deletes_no_files() {
        let h = TempHome::new();
        let victim = h.0.join("bucket");
        fs::create_dir_all(&victim).unwrap();
        let mut cfg = Config::default();
        cfg.installed.insert("../bucket".into(), Installed { version: "1".into(),
            source: "t".into(), dir: victim.to_string_lossy().into(), bins: vec![] });
        config::save(&h.0, &cfg).unwrap();
        uninstall(&h.0, "../bucket").unwrap();
        assert!(victim.exists());
    }
    #[test] fn bug08_uninstall_removes_old_versions_and_package_folder() {
        let h = TempHome::new();
        seed(&h.0, "gron", "0.7.1", &["gron"]);
        fs::create_dir_all(package_dir(&h.0, "gron").join("0.7.0")).unwrap();
        uninstall(&h.0, "gron").unwrap();
        assert!(!package_dir(&h.0, "gron").exists());
        assert!(!shim_path(&h.0, "gron").exists());
    }
    #[test] fn leftover_of_a_failed_removal_is_not_forgotten() {
        let h = TempHome::new();
        let dir = seed(&h.0, "gron", "1", &["gron"]);
        let package = package_dir(&h.0, "gron");
        fs::rename(&package, h.0.join("apps/.removing-gron")).unwrap();
        uninstall(&h.0, "gron").unwrap();
        assert!(!h.0.join("apps/.removing-gron").exists() && !dir.exists());
    }
    #[test] fn dotted_command_names_and_reserved_names() {
        let h = TempHome::new();
        let s = |a: &str| shim_path(&h.0, a).file_name().unwrap().to_string_lossy().to_string();
        let ext = if cfg!(windows) { ".cmd" } else { "" };
        assert_eq!(s("python3.11"), format!("python3.11{ext}"));
        assert_eq!(s("jq.exe"), format!("jq{ext}"));
        for n in ["con", "NUL", "com1", "aux.txt"] { assert!(!valid_name(n), "{n}"); }
        assert!(valid_name("console") && valid_name("com10"));
        for v in ["..", "a/b", "1%X%", "1.", "a:b"] { assert!(!safe_version(v), "{v}"); }
    }
    #[cfg(windows)]
    #[test] fn uninstall_does_not_follow_junctions() {
        let h = TempHome::new();
        let dir = seed(&h.0, "gron", "1", &["gron"]);
        let outside = h.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "x").unwrap();
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"])
            .arg(dir.join("link")).arg(&outside).output().unwrap().status.success());
        uninstall(&h.0, "gron").unwrap();
        assert!(outside.join("keep").exists());
    }
    #[test] fn legacy_entry_with_a_broad_dir_keeps_other_shims() {
        for broad in ["", "apps"] {
            let h = TempHome::new();
            seed(&h.0, "other", "1", &["other"]);
            let mut cfg = config::load(&h.0).unwrap();
            let dir = if broad.is_empty() { h.0.clone() } else { h.0.join(broad) };
            cfg.installed.insert("../x".into(), Installed { version: "1".into(),
                source: "t".into(), dir: dir.to_string_lossy().into(), bins: vec![] });
            config::save(&h.0, &cfg).unwrap();
            uninstall(&h.0, "../x").unwrap();
            assert!(shim_path(&h.0, "other").exists(), "dir = home/{broad}");
        }
    }
    #[test] fn a_stored_dir_with_parent_parts_removes_no_shims() {
        let h = TempHome::new();
        let dir = h.0.join("apps").join("..").join("x");
        make_shim(&h.0, "theirs", &dir.join("t.exe")).unwrap();
        let mut cfg = config::load(&h.0).unwrap();
        cfg.installed.insert("../x".into(), Installed { version: "1".into(),
            source: "t".into(), dir: dir.to_string_lossy().into(), bins: vec![] });
        config::save(&h.0, &cfg).unwrap();
        uninstall(&h.0, "../x").unwrap();
        assert!(shim_path(&h.0, "theirs").exists());
    }
    #[test] fn uninstall_keeps_shims_of_other_packages() {
        let h = TempHome::new();
        seed(&h.0, "tool", "1", &["tool"]);
        // Another package took over the same command name, and a third one
        // is literally named like a shim of someone else.
        seed(&h.0, "other", "1", &["tool"]);
        uninstall(&h.0, "tool").unwrap();
        assert!(points_into(&shim_path(&h.0, "tool"), &package_dir(&h.0, "other")));
    }
}

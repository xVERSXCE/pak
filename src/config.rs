//! config.json: a file that cannot be read must stop pak, never be
//! replaced by an empty one.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)] pub pins: BTreeMap<String, Option<String>>,
    #[serde(default)] pub sources: Vec<String>,
    #[serde(default)] pub installed: BTreeMap<String, Installed>,
    #[serde(default)] pub self_repo: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Installed {
    pub version: String,
    pub source: String,
    pub dir: String,
    /// Shim names created for this package (e.g. "rg" for ripgrep).
    /// Empty for installs recorded before this field.
    #[serde(default)] pub bins: Vec<String>,
}

pub fn load(home: &Path) -> Result<Config, String> {
    let path = home.join("config.json");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!(
        "{} is damaged ({e}). Nothing was changed; fix or move the file first.", path.display()))
}

/// Writes a sibling file first and renames it over the old one, so an
/// interrupted write cannot leave half a config behind.
pub fn save(home: &Path, cfg: &Config) -> Result<(), String> {
    let path = home.join("config.json");
    let tmp = home.join("config.json.tmp");
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::create_dir_all(home)
        .and_then(|_| fs::write(&tmp, text))
        .and_then(|_| fs::rename(&tmp, &path))
        .map_err(|e| format!("cannot save {}: {e}", path.display()))
}

pub fn pin(home: &Path, spec: &str) -> Result<String, String> {
    let (name, version) = match spec.split_once('@') {
        Some((n, v)) if !v.is_empty() => (n, Some(v.to_string())),
        Some(_) => return Err(format!("'{spec}': version after @ is empty")),
        None => (spec, None),
    };
    if name.is_empty() { return Err(format!("'{spec}': package name is empty")); }
    let mut cfg = load(home)?;
    cfg.pins.insert(name.to_string(), version);
    save(home, &cfg)?;
    Ok(format!("pinned {spec}"))
}

/// Accepts the same spelling as `pin`, including "name@version".
pub fn unpin(home: &Path, spec: &str) -> Result<String, String> {
    let name = spec.split_once('@').map(|(n, _)| n).unwrap_or(spec);
    let mut cfg = load(home)?;
    if cfg.pins.remove(name).is_none() { return Err(format!("{name} is not pinned")); }
    save(home, &cfg)?;
    Ok(format!("unpinned {name}"))
}

/// Custom sources are not read by search or install yet, so adding one is
/// refused instead of pretending it worked.
pub fn source_add(_url: &str) -> Result<String, String> {
    Err("custom sources are not supported yet; nothing was added".into())
}

pub fn source_remove(home: &Path, url: &str) -> Result<String, String> {
    let mut cfg = load(home)?;
    let before = cfg.sources.len();
    cfg.sources.retain(|s| s != url);
    if cfg.sources.len() == before { return Err(format!("no such source: {url}")); }
    save(home, &cfg)?;
    Ok(format!("source removed: {url}"))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Throwaway PAK_HOME, removed on drop.
    pub struct TempHome(pub PathBuf);
    impl TempHome {
        pub fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!("pak-test-{}-{}", std::process::id(),
                                                      N.fetch_add(1, Ordering::SeqCst)));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            TempHome(p)
        }
    }
    impl Drop for TempHome {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test] fn bug05_damaged_config_is_never_overwritten() {
        let h = TempHome::new();
        let file = h.0.join("config.json");
        fs::write(&file, r#"{"pins":{"keepme":null},"#).unwrap();
        assert!(load(&h.0).is_err());
        assert!(pin(&h.0, "jq").is_err());
        assert!(source_remove(&h.0, "x").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"pins":{"keepme":null},"#);
    }
    #[test] fn bug05_bom_is_accepted() {
        let h = TempHome::new();
        fs::write(h.0.join("config.json"), "\u{feff}{\"pins\":{\"a\":null}}").unwrap();
        assert!(load(&h.0).unwrap().pins.contains_key("a"));
    }
    #[test] fn bug11_source_add_is_reported_as_not_functional() {
        assert!(source_add("https://example.invalid").is_err());
        assert!(source_remove(&TempHome::new().0, "nope").is_err());
    }
    #[test] fn bug12_unpin_accepts_name_at_version() {
        let h = TempHome::new();
        pin(&h.0, "gron@0.7.1").unwrap();
        unpin(&h.0, "gron@0.7.1").unwrap();
        assert!(load(&h.0).unwrap().pins.is_empty());
        assert!(unpin(&h.0, "gron").is_err());
    }
    #[test] fn old_config_without_bins_still_loads() {
        let inst: Installed = serde_json::from_str(
            r#"{"version":"1.0","source":"scoop-main","dir":"C:\\x"}"#).unwrap();
        assert!(inst.bins.is_empty());
    }
}

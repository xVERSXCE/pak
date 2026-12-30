//! pak — native client for open package sources.
//! Reads Scoop bucket manifests (Unlicense/MIT), winget-pkgs manifests (MIT),
//! and the npm / PyPI / crates.io registries directly.
//! No winget, Scoop, Chocolatey, npm, pip or cargo needs to be
//! installed for pak to work.
//! Installs verify SHA-256 when the manifest provides one and drop a shim
//! into ~/.pak/shims — the single folder that goes on PATH once.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)] pins: BTreeMap<String, Option<String>>,
    #[serde(default)] sources: Vec<String>,
    #[serde(default)] installed: BTreeMap<String, Installed>,
    #[serde(default)] self_repo: Option<String>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Installed {
    version: String,
    source: String,
    dir: String,
    /// Shim names created for this package (e.g. "rg" for ripgrep), so
    /// uninstall removes exactly those instead of guessing from the
    /// package name. Empty for installs recorded before this field.
    #[serde(default)] bins: Vec<String>,
}

fn home() -> PathBuf {
    std::env::var_os("PAK_HOME").map(PathBuf::from)
        .unwrap_or_else(|| dirs_home().join(".pak"))
}
fn dirs_home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}
fn shims() -> PathBuf { home().join("shims") }
fn load() -> Config {
    fs::read_to_string(home().join("config.json"))
        .ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
fn save(cfg: &Config) {
    let _ = fs::create_dir_all(home());
    let _ = fs::write(home().join("config.json"), serde_json::to_string_pretty(cfg).unwrap());
}
fn agent() -> ureq::Agent {
    // Respect HTTPS_PROXY/HTTP_PROXY (corporate networks, sandboxes).
    let proxy = std::env::var("HTTPS_PROXY").or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY")).or_else(|_| std::env::var("http_proxy")).ok();
    match proxy.and_then(|p| ureq::Proxy::new(&p).ok()) {
        Some(p) => ureq::AgentBuilder::new().proxy(p).build(),
        None => ureq::AgentBuilder::new().build(),
    }
}
fn get(url: &str) -> Result<String, String> {
    agent().get(url).set("User-Agent", "pak/0.2").call()
        .map_err(|e| { if std::env::var("PAK_DEBUG").is_ok() { eprintln!("pak debug: {url}: {e}"); } e.to_string() })?.into_string().map_err(|e| e.to_string())
}
fn get_json(url: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(&get(url)?).map_err(|e| e.to_string())
}

// ---------- Scoop bucket manifests (native install path) ----------
#[derive(Deserialize, Clone)]
struct ScoopManifest {
    version: String,
    #[serde(default)] description: Option<String>,
    #[serde(default)] url: Option<serde_json::Value>,
    #[serde(default)] hash: Option<serde_json::Value>,
    #[serde(default)] architecture: Option<serde_json::Value>,
    #[serde(default)] bin: Option<serde_json::Value>,
}
impl ScoopManifest {
    fn artifact(&self) -> Option<(String, Option<String>)> {
        let pick = |v: &Option<serde_json::Value>| -> Option<String> {
            match v { Some(serde_json::Value::String(s)) => Some(s.clone()),
                      Some(serde_json::Value::Array(a)) => a.first()?.as_str().map(|s| s.to_string()),
                      _ => None }
        };
        if let (Some(u), h) = (pick(&self.url), pick(&self.hash)) { return Some((u, h)); }
        let arch = if cfg!(target_arch = "x86_64") { "64bit" } else { "arm64" };
        let a = self.architecture.as_ref()?.get(arch)?;
        let url = pick(&a.get("url").cloned())?;
        let hash = pick(&a.get("hash").cloned());
        Some((url, hash))
    }
    /// (exe path in the artifact, shim name). Scoop's bin entries are either
    /// "app.exe" or ["app.exe", "alias", ...]; the alias is the command name
    /// users type, so it decides the shim name when present.
    fn bins(&self) -> Vec<(String, String)> {
        let stem = |s: &str| Path::new(s).file_stem().unwrap_or_default()
            .to_string_lossy().to_string();
        match &self.bin {
            Some(serde_json::Value::String(s)) => vec![(s.clone(), stem(s))],
            Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| match v {
                serde_json::Value::String(s) => Some((s.clone(), stem(s))),
                serde_json::Value::Array(inner) => {
                    let exe = inner.first()?.as_str()?.to_string();
                    let alias = inner.get(1).and_then(|x| x.as_str())
                        .map(|s| s.to_string()).unwrap_or_else(|| stem(&exe));
                    Some((exe, alias))
                }
                _ => None }).collect(),
            _ => vec![],
        }
    }
}
const BUCKETS: &[(&str, &str)] = &[
    ("scoop-main", "https://raw.githubusercontent.com/ScoopInstaller/Main/master/bucket"),
    ("scoop-extras", "https://raw.githubusercontent.com/ScoopInstaller/Extras/master/bucket"),
];
fn scoop_manifest(name: &str) -> Option<(String, ScoopManifest)> {
    for (label, base) in BUCKETS {
        if let Ok(text) = get(&format!("{base}/{name}.json")) {
            if let Ok(m) = serde_json::from_str::<ScoopManifest>(&text) {
                return Some((label.to_string(), m));
            }
        }
    }
    None
}
fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new(); h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
fn download(url: &str) -> Result<Vec<u8>, String> {
    let resp = agent().get(url).set("User-Agent", "pak/0.2").call().map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    resp.into_reader().take(512 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}
fn extract_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = f.enclosed_name().map(|p| p.to_path_buf()) else { continue };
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
fn make_shim(name: &str, target: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(shims()).map_err(|e| e.to_string())?;
    let stem = Path::new(name).file_stem().unwrap_or_default().to_string_lossy().to_string();
    if cfg!(windows) {
        let shim = shims().join(format!("{stem}.cmd"));
        fs::write(&shim, format!("@echo off\r\n\"{}\" %*\r\n", target.display())).map_err(|e| e.to_string())?;
        Ok(shim)
    } else {
        let shim = shims().join(&stem);
        fs::write(&shim, format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", target.display())).map_err(|e| e.to_string())?;
        #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?; }
        Ok(shim)
    }
}
fn find_exe(dir: &Path, bin: &str) -> Option<PathBuf> {
    let direct = dir.join(bin);
    if direct.exists() { return Some(direct); }
    for entry in walk(dir) {
        if entry.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(
            Path::new(bin).file_name().unwrap_or_default().to_string_lossy().as_ref())).unwrap_or(false) {
            return Some(entry);
        }
    }
    None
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

// ---------- commands ----------
fn cmd_doctor() -> i32 {
    let cfg = load();
    println!("pak home: {}", home().display());
    let on_path = std::env::var("PATH").unwrap_or_default().contains(&shims().to_string_lossy().to_string());
    println!("shims:    {} ({})", shims().display(), if on_path { "on PATH" } else { "NOT on PATH — run: pak setup-path" });
    println!("sources:  scoop-main, scoop-extras, winget-pkgs, npm, PyPI, crates.io + {} custom", cfg.sources.len());
    println!("installed: {}   pins: {}", cfg.installed.len(), cfg.pins.len());
    println!("no other package manager required.");
    0
}
fn cmd_setup_path() -> i32 {
    let _ = fs::create_dir_all(shims());
    if cfg!(windows) {
        let script = format!(
            "$p=[Environment]::GetEnvironmentVariable('Path','User'); if($p -notlike '*{}*'){{[Environment]::SetEnvironmentVariable('Path',\"$p;{}\",'User'); 'added'}} else {{'already there'}}",
            shims().display(), shims().display());
        match std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).output() {
            Ok(o) => println!("pak: shims {} — open a new terminal", String::from_utf8_lossy(&o.stdout).trim()),
            Err(e) => { eprintln!("pak: {e}"); return 1; }
        }
    } else {
        println!("pak: add to your shell profile:\n  export PATH=\"{}:$PATH\"", shims().display());
    }
    0
}
fn url_encode(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' =>
            (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}
/// winget catalog search via the public winget.run index, so a bare name
/// finds the full package ID (searching "pawnio" finds "namazso.PawnIO").
/// Search only for now: installs still come from Scoop manifests.
fn winget_search(pkg: &str) -> Vec<(String, String, String)> {
    let url = format!("https://api.winget.run/v2/packages?query={}&take=10",
                      url_encode(pkg));
    let Ok(v) = get_json(&url) else { return vec![] };
    let pkgs = v["Packages"].as_array().or_else(|| v["packages"].as_array());
    let Some(pkgs) = pkgs else { return vec![] };
    let needle = pkg.to_lowercase();
    pkgs.iter().filter_map(|p| {
        let id = p["Id"].as_str().or_else(|| p["id"].as_str())?.to_string();
        let latest = if p["Latest"].is_object() { &p["Latest"] } else { &p["latest"] };
        let name = latest["Name"].as_str().or_else(|| latest["name"].as_str())
            .unwrap_or("").to_string();
        // The index does fuzzy text search; keep only hits whose ID or name
        // actually contains what was typed, so results stay honest.
        if !id.to_lowercase().contains(&needle)
            && !name.to_lowercase().contains(&needle) { return None; }
        let versions = p["Versions"].as_array().or_else(|| p["versions"].as_array());
        let version = versions.and_then(|vs| vs.iter()
            .filter_map(|x| x.as_str()).last()).unwrap_or("?").to_string();
        let desc = latest["Description"].as_str()
            .or_else(|| latest["description"].as_str()).unwrap_or("").to_string();
        Some((id, version, desc))
    }).take(5).collect()
}
/// Exact winget ID lookup in the official winget-pkgs repo, so
/// `pak search namazso.PawnIO` matches the ID even when the fuzzy
/// index above is stale and does not know the package yet.
fn winget_id_lookup(id: &str) -> Option<(String, String, String)> {
    let (publisher, rest) = id.split_once('.')?;
    if publisher.is_empty() || rest.is_empty() { return None; }
    let first = publisher.chars().next()?.to_lowercase().to_string();
    let path = format!("manifests/{first}/{publisher}/{}",
                       rest.replace('.', "/"));
    let url = format!(
        "https://api.github.com/repos/microsoft/winget-pkgs/contents/{path}");
    let v = get_json(&url).ok()?;
    let mut versions: Vec<String> = v.as_array()?.iter()
        .filter(|e| e["type"].as_str() == Some("dir"))
        .filter_map(|e| e["name"].as_str().map(|s| s.to_string())).collect();
    // Numeric-segment compare so 1.10 sorts after 1.9.
    let key = |s: &str| s.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    versions.sort_by(|a, b| key(a).cmp(&key(b)).then(a.cmp(b)));
    let latest = versions.last()?.clone();
    // Best-effort description from the en-US locale manifest.
    let locale = format!("https://raw.githubusercontent.com/microsoft/\
        winget-pkgs/master/{path}/{latest}/{id}.locale.en-US.yaml");
    let desc = get(&locale).ok()
        .and_then(|text| text.lines()
            .find_map(|l| l.strip_prefix("ShortDescription:"))
            .map(|s| s.trim().trim_matches('"').to_string()))
        .unwrap_or_default();
    Some((id.to_string(), latest, desc))
}
fn cmd_search(pkg: &str) -> i32 {
    let mut found = false;
    let mut seen: Vec<String> = vec![];
    if pkg.contains('.') {
        if let Some((id, version, desc)) = winget_id_lookup(pkg) {
            println!("[winget] {id} {version} — {desc}");
            seen.push(id.to_lowercase());
            found = true;
        }
    }
    for (id, version, desc) in winget_search(pkg) {
        if seen.contains(&id.to_lowercase()) { continue; }
        println!("[winget] {id} {version} — {desc}");
        found = true;
    }
    if let Some((src, m)) = scoop_manifest(pkg) {
        println!("[{src}] {pkg} {} — {}", m.version, m.description.clone().unwrap_or_default());
        found = true;
    }
    if let Ok(v) = get_json(&format!("https://registry.npmjs.org/{pkg}")) {
        if let Some(ver) = v["dist-tags"]["latest"].as_str() {
            println!("[npm] {pkg} {ver} — {}", v["description"].as_str().unwrap_or("")); found = true;
        }
    }
    if let Ok(v) = get_json(&format!("https://pypi.org/pypi/{pkg}/json")) {
        println!("[pypi] {pkg} {} — {}", v["info"]["version"].as_str().unwrap_or("?"),
                 v["info"]["summary"].as_str().unwrap_or("")); found = true;
    }
    if let Ok(v) = get_json(&format!("https://crates.io/api/v1/crates/{pkg}")) {
        println!("[crates] {pkg} {} — {}", v["crate"]["max_version"].as_str().unwrap_or("?"),
                 v["crate"]["description"].as_str().unwrap_or("")); found = true;
    }
    // Homebrew (macOS): formulae + casks via the public JSON API.
    if let Ok(v) = get_json(&format!("https://formulae.brew.sh/api/formula/{pkg}.json")) {
        println!("[brew] {pkg} {} — {}", v["versions"]["stable"].as_str().unwrap_or("?"),
                 v["desc"].as_str().unwrap_or("")); found = true;
    }
    if let Ok(v) = get_json(&format!("https://formulae.brew.sh/api/cask/{pkg}.json")) {
        println!("[brew-cask] {pkg} {} — {}", v["version"].as_str().unwrap_or("?"),
                 v["desc"].as_str().unwrap_or("")); found = true;
    }
    if !found { println!("pak: '{pkg}' not found in any source"); return 1; }
    0
}
fn install_scoop(name: &str, dry: bool) -> Result<Installed, String> {
    let (src, m) = scoop_manifest(name).ok_or_else(|| format!("'{name}' not in scoop buckets"))?;
    let (url, hash) = m.artifact().ok_or("manifest has no artifact for this architecture")?;
    println!("pak: {name} {} from {src}\n  {url}", m.version);
    if dry { return Ok(Installed { version: m.version, source: src,
                                   dir: String::new(), bins: vec![] }); }
    let bytes = download(&url)?;
    if let Some(expected) = &hash {
        let expected = expected.trim_start_matches("sha256:").to_lowercase();
        let actual = sha256_hex(&bytes);
        if actual != expected { return Err(format!("SHA-256 mismatch!\n  expected {expected}\n  actual   {actual}")); }
        println!("pak: SHA-256 verified");
    } else { println!("pak: warning — manifest has no hash to verify"); }
    let dest = home().join("apps").join(name).join(&m.version);
    fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    if url.to_lowercase().ends_with(".zip") || url.to_lowercase().contains(".zip#") {
        extract_zip(&bytes, &dest)?;
    } else {
        let file = url.rsplit('/').next().unwrap_or(name).split('#').next().unwrap_or(name);
        fs::write(dest.join(file), &bytes).map_err(|e| e.to_string())?;
    }
    let bins = if m.bins().is_empty() {
        vec![(format!("{name}.exe"), name.to_string())]
    } else { m.bins() };
    let mut shim_names = vec![];
    for (bin, alias) in &bins {
        match find_exe(&dest, bin) {
            Some(exe) => {
                println!("pak: shim -> {}", make_shim(alias, &exe)?.display());
                shim_names.push(alias.clone());
            }
            None => println!("pak: warning — bin '{bin}' not found in {}", dest.display()),
        }
    }
    Ok(Installed { version: m.version, source: src,
                   dir: dest.to_string_lossy().to_string(), bins: shim_names })
}
fn cmd_install(pkg: &str, dry: bool) -> i32 {
    match install_scoop(pkg, dry) {
        Ok(inst) => {
            if dry {
                println!("pak: dry-run — would install {pkg} {} from {}. Nothing installed.",
                         inst.version, inst.source);
            } else {
                let mut cfg = load(); cfg.installed.insert(pkg.to_string(), inst); save(&cfg);
                println!("pak: {pkg} installed. New terminal if PATH was just set up.");
            }
            0
        }
        Err(e) => { eprintln!("pak: {e}"); 1 }
    }
}
const VERSION: &str = env!("CARGO_PKG_VERSION");
fn asset_matches(name: &str) -> bool {
    let n = name.to_lowercase();
    let os_ok = if cfg!(windows) { n.contains("windows") || n.ends_with(".exe") }
        else if cfg!(target_os = "macos") { n.contains("macos") || n.contains("darwin") }
        else { n.contains("linux") };
    let arch_ok = if cfg!(target_arch = "x86_64") { n.contains("x86_64") || n.contains("x64") || n.contains("amd64") }
        else { n.contains("arm64") || n.contains("aarch64") };
    os_ok && arch_ok && !n.ends_with(".sha256") && !n.ends_with(".txt")
}
fn cmd_self_update(repo_arg: Option<&str>, dry: bool) -> i32 {
    let mut cfg = load();
    if let Some(r) = repo_arg { cfg.self_repo = Some(r.to_string()); save(&cfg); }
    let Some(repo) = cfg.self_repo.clone().or_else(|| std::env::var("PAK_REPO").ok()) else {
        eprintln!("pak: set your GitHub repo once:  pak self-update --repo <owner>/<repo>");
        return 2;
    };
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    println!("pak: checking {repo} (current v{VERSION})");
    let rel = match get_json(&url) { Ok(v) => v, Err(e) => { eprintln!("pak: {e}"); return 1; } };
    let tag = rel["tag_name"].as_str().unwrap_or("?");
    let latest = tag.trim_start_matches('v');
    if latest == VERSION { println!("pak: already current (v{VERSION})"); return 0; }
    let assets = rel["assets"].as_array().cloned().unwrap_or_default();
    let Some(asset) = assets.iter().find(|a| asset_matches(a["name"].as_str().unwrap_or(""))) else {
        eprintln!("pak: release {tag} has no asset for this OS/arch"); return 1;
    };
    let name = asset["name"].as_str().unwrap_or("pak");
    let dl = asset["browser_download_url"].as_str().unwrap_or("");
    println!("pak: v{VERSION} -> {tag}  ({name})");
    if dry { println!("$ download {dl}"); return 0; }
    let bytes = match download(dl) { Ok(b) => b, Err(e) => { eprintln!("pak: {e}"); return 1; } };
    // Verify against a sibling .sha256 asset when the release provides one.
    if let Some(sum) = assets.iter().find(|a| a["name"].as_str() == Some(&format!("{name}.sha256"))) {
        if let Ok(text) = get(sum["browser_download_url"].as_str().unwrap_or("")) {
            let expected = text.split_whitespace().next().unwrap_or("").to_lowercase();
            if sha256_hex(&bytes) != expected {
                eprintln!("pak: SHA-256 mismatch — refusing to install"); return 1;
            }
            println!("pak: SHA-256 verified");
        }
    }
    let exe = match std::env::current_exe() { Ok(e) => e, Err(e) => { eprintln!("pak: {e}"); return 1; } };
    let staging = exe.with_extension("new");
    if let Err(e) = fs::write(&staging, &bytes) { eprintln!("pak: {e}"); return 1; }
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staging, fs::Permissions::from_mode(0o755)); }
    // Windows cannot overwrite a running exe: move old aside, move new in.
    let old = exe.with_extension("old");
    let _ = fs::remove_file(&old);
    if let Err(e) = fs::rename(&exe, &old).and_then(|_| fs::rename(&staging, &exe)) {
        eprintln!("pak: could not replace binary: {e}"); return 1;
    }
    println!("pak: updated to {tag}. Old binary kept at {} until next run.", old.display());
    0
}
/// What a pin means for a candidate version: no pin -> update freely;
/// pin without version -> never update; pin at a version -> update only
/// to exactly that version, never past it.
fn pin_blocks(cfg: &Config, name: &str, candidate: &str) -> Option<String> {
    match cfg.pins.get(name) {
        None => None,
        Some(None) => Some(format!("{name} pinned — skipping")),
        Some(Some(v)) if v != candidate =>
            Some(format!("{name} pinned at {v} — not updating to {candidate}")),
        Some(Some(_)) => None,
    }
}
fn cmd_outdated() -> i32 {
    let cfg = load();
    // pak checks itself first.
    match cfg.self_repo.clone().or_else(|| std::env::var("PAK_REPO").ok()) {
        Some(repo) => match get_json(&format!("https://api.github.com/repos/{repo}/releases/latest")) {
            Ok(rel) => {
                let latest = rel["tag_name"].as_str().unwrap_or("?").trim_start_matches('v');
                if latest != VERSION {
                    println!("pak: {VERSION} -> {latest}  (run: pak update pak)");
                } else { println!("pak: {VERSION} (current)"); }
            }
            Err(_) => println!("pak: {VERSION} (self-check unreachable)"),
        },
        None => println!("pak: {VERSION} (set repo once: pak self-update --repo owner/repo)"),
    }
    if cfg.installed.is_empty() { println!("pak: nothing installed yet"); return 0; }
    for (name, inst) in &cfg.installed {
        match scoop_manifest(name) {
            Some((_, m)) if m.version != inst.version =>
                println!("{name}: {} -> {}{}", inst.version, m.version,
                         match cfg.pins.get(name) {
                             Some(Some(v)) => format!("  (pinned at {v}, excluded)"),
                             Some(None) => "  (pinned, excluded)".to_string(),
                             None => String::new(),
                         }),
            Some(_) => println!("{name}: {} (current)", inst.version),
            None => println!("{name}: {} (source unreachable)", inst.version),
        }
    }
    0
}
fn cmd_update(only: Option<&str>, except: &[String], dry: bool) -> i32 {
    let cfg = load();
    let names: Vec<String> = match only {
        Some(n) => vec![n.to_string()],
        None => cfg.installed.keys().cloned().collect(),
    };
    let mut rc = 0;
    for name in names {
        if except.contains(&name) {
            println!("pak: {name} excluded — skipping"); continue;
        }
        let current = cfg.installed.get(&name).map(|i| i.version.clone());
        match scoop_manifest(&name) {
            Some((_, m)) if Some(&m.version) == current.as_ref() =>
                println!("pak: {name} {} already current", m.version),
            Some((_, m)) => match pin_blocks(&cfg, &name, &m.version) {
                Some(why) => println!("pak: {why}"),
                None => { rc |= cmd_install(&name, dry); }
            },
            None => { println!("pak: {name} not found in sources"); rc = 1; }
        }
    }
    rc
}
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dry = args.iter().any(|a| a == "--dry-run");
    let args: Vec<String> = args.into_iter().filter(|a| a != "--dry-run").collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    let arg = args.get(1).map(|s| s.as_str());
    let rc = match cmd {
        "doctor" => cmd_doctor(),
        "setup-path" => cmd_setup_path(),
        "search" => arg.map(cmd_search).unwrap_or(2),
        "install" => arg.map(|p| cmd_install(p, dry)).unwrap_or(2),
        "outdated" => cmd_outdated(),
        "self-update" => {
            let repo = args.windows(2).find(|w| w[0] == "--repo").map(|w| w[1].as_str());
            cmd_self_update(repo, dry)
        }
        "update" if arg == Some("pak") => cmd_self_update(None, dry),
        "update" => {
            let except: Vec<String> = args.windows(2)
                .filter(|w| w[0] == "--except").map(|w| w[1].clone()).collect();
            let only = arg.filter(|a| !a.starts_with("--"));
            cmd_update(only, &except, dry)
        }
        "pin" | "unpin" => {
            let Some(pkg) = arg else { return ExitCode::from(2) };
            let mut cfg = load();
            if cmd == "pin" {
                let (n, v) = pkg.split_once('@').map(|(n, v)| (n, Some(v.to_string())))
                    .unwrap_or((pkg, None));
                cfg.pins.insert(n.to_string(), v);
                println!("pak: pinned {pkg}");
            } else { cfg.pins.remove(pkg); println!("pak: unpinned {pkg}"); }
            save(&cfg); 0
        }
        "pins" => { println!("{}", serde_json::to_string_pretty(&load().pins).unwrap()); 0 }
        "source" => {
            let mut cfg = load();
            match (arg, args.get(2)) {
                (Some("add"), Some(url)) => { if !cfg.sources.contains(url) { cfg.sources.push(url.clone()); save(&cfg); }
                    println!("pak: source added: {url}"); 0 }
                (Some("remove"), Some(url)) => { cfg.sources.retain(|s| s != url); save(&cfg);
                    println!("pak: source removed: {url}"); 0 }
                _ => { println!("{}", if cfg.sources.is_empty() { "pak: no custom sources".into() }
                        else { cfg.sources.join("\n") }); 0 }
            }
        }
        "uninstall" => {
            let Some(pkg) = arg else { return ExitCode::from(2) };
            let mut cfg = load();
            if let Some(inst) = cfg.installed.remove(pkg) {
                // Remove the shims this package actually created (ripgrep's
                // is rg.cmd, not ripgrep.cmd), plus any legacy shim whose
                // contents point into the install dir.
                let mut names: Vec<String> = inst.bins.clone();
                names.push(pkg.to_string());
                for name in &names {
                    let _ = fs::remove_file(shims().join(name));
                    let _ = fs::remove_file(shims().join(format!("{name}.cmd")));
                }
                if !inst.dir.is_empty() {
                    if let Ok(rd) = fs::read_dir(shims()) {
                        for e in rd.flatten() {
                            let p = e.path();
                            if fs::read_to_string(&p)
                                .map(|c| c.contains(&inst.dir)).unwrap_or(false) {
                                let _ = fs::remove_file(&p);
                            }
                        }
                    }
                }
                let _ = fs::remove_dir_all(&inst.dir);
                save(&cfg); println!("pak: {pkg} removed"); 0
            } else { println!("pak: {pkg} is not installed by pak"); 1 }
        }
        _ => {
            println!("pak — one CLI over open package sources. No other manager required.\n\n  pak doctor | setup-path\n  pak search <pkg>\n  pak install <pkg> [--dry-run]\n  pak outdated\n  pak pin <pkg>[@version] | unpin <pkg> | pins\n  pak update [pkg] [--except <pkg>]\n  pak update pak | self-update [--repo owner/repo]\n  pak source add|remove|list [url]\n  pak uninstall <pkg>");
            0
        }
    };
    ExitCode::from(rc as u8)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn sha256_known_vector() {
        assert_eq!(sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
    #[test] fn asset_selection() {
        assert!(asset_matches(if cfg!(windows) { "pak-windows-x86_64.exe" } else { "pak-linux-x86_64" }));
        assert!(!asset_matches("pak-linux-x86_64.sha256"));
    }
    #[test] fn scoop_manifest_arch_artifact() {
        let m: ScoopManifest = serde_json::from_str(r#"{"version":"1.0",
            "architecture":{"64bit":{"url":"https://x/app.zip","hash":"abc"}},
            "bin":[["app.exe","app"]]}"#).unwrap();
        assert_eq!(m.artifact().unwrap().0, "https://x/app.zip");
        assert_eq!(m.bins(), vec![("app.exe".to_string(), "app".to_string())]);
    }
    #[test] fn bin_alias_decides_shim_name() {
        // ripgrep's Scoop manifest: exe rg.exe, command name rg.
        let m: ScoopManifest = serde_json::from_str(
            r#"{"version":"14.0","bin":[["rg.exe","rg"]]}"#).unwrap();
        assert_eq!(m.bins(), vec![("rg.exe".to_string(), "rg".to_string())]);
        let m: ScoopManifest = serde_json::from_str(
            r#"{"version":"1.0","bin":"tool.exe"}"#).unwrap();
        assert_eq!(m.bins(), vec![("tool.exe".to_string(), "tool".to_string())]);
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
    #[test] fn url_encoding_keeps_package_ids() {
        assert_eq!(url_encode("namazso.PawnIO"), "namazso.PawnIO");
        assert_eq!(url_encode("a b+c"), "a%20b%2Bc");
    }
    #[test] fn old_config_without_bins_still_loads() {
        let inst: Installed = serde_json::from_str(
            r#"{"version":"1.0","source":"scoop-main","dir":"C:\\x"}"#).unwrap();
        assert!(inst.bins.is_empty());
    }
}

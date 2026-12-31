//! pak — native client for open package sources.
//! Reads Scoop bucket manifests (Unlicense/MIT), winget-pkgs manifests (MIT),
//! and the npm / PyPI / crates.io registries directly.
//! No winget, Scoop, Chocolatey, npm, pip or cargo needs to be
//! installed for pak to work.
//! Installs verify SHA-256 when the manifest provides one and drop a shim
//! into ~/.pak/shims — the single folder that goes on PATH once.
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod cli;
mod config;
mod files;
mod net;
mod sources;
use config::{Config, Installed};

fn home() -> PathBuf {
    std::env::var_os("PAK_HOME").map(PathBuf::from)
        .unwrap_or_else(|| dirs_home().join(".pak"))
}
fn dirs_home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}
fn shims() -> PathBuf { files::shims(&home()) }
/// Reads the config or ends the command: a damaged file is never replaced.
fn load() -> Config {
    config::load(&home()).unwrap_or_else(|e| { eprintln!("pak: {e}"); std::process::exit(1) })
}
fn save(cfg: &Config) {
    if let Err(e) = config::save(&home(), cfg) { eprintln!("pak: {e}"); std::process::exit(1) }
}
fn get(url: &str) -> Result<String, String> {
    net::text(&net::http, url).map_err(|e| e.to_string())
}
fn get_json(url: &str) -> Result<serde_json::Value, String> {
    net::json(&net::http, url).map_err(|e| e.to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new(); h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
fn download(url: &str) -> Result<Vec<u8>, String> {
    net::http(url).map_err(|e| e.to_string())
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
    println!("sources:  scoop-main, scoop-extras, winget-pkgs, npm, PyPI, crates.io (custom sources: not supported yet)");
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
fn cmd_search(pkg: &str) -> i32 {
    let r = sources::search(&net::http, pkg);
    for l in &r.lines { println!("{l}"); }
    if !r.unreachable.is_empty() {
        eprintln!("pak: could not reach: {} (results are incomplete)", r.unreachable.join(", "));
    }
    if r.lines.is_empty() {
        if r.unreachable.is_empty() { println!("pak: '{pkg}' not found in any source"); }
        return 1;
    }
    0
}
fn install_scoop(name: &str, dry: bool) -> Result<Installed, String> {
    let (src, m) = sources::scoop_manifest(&net::http, name)?
        .ok_or_else(|| format!("'{name}' not in scoop buckets"))?;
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
                println!("pak: shim -> {}", files::make_shim(&home(), alias, &exe)?.display());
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
        match sources::scoop_manifest(&net::http, name) {
            Ok(Some((_, m))) if m.version != inst.version =>
                println!("{name}: {} -> {}{}", inst.version, m.version,
                         match cfg.pins.get(name) {
                             Some(Some(v)) => format!("  (pinned at {v}, excluded)"),
                             Some(None) => "  (pinned, excluded)".to_string(),
                             None => String::new(),
                         }),
            Ok(Some(_)) => println!("{name}: {} (current)", inst.version),
            Ok(None) => println!("{name}: {} (no longer in sources)", inst.version),
            Err(e) => println!("{name}: {} ({e})", inst.version),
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
        match sources::scoop_manifest(&net::http, &name) {
            Ok(Some((_, m))) if Some(&m.version) == current.as_ref() =>
                println!("pak: {name} {} already current", m.version),
            Ok(Some((_, m))) => match pin_blocks(&cfg, &name, &m.version) {
                Some(why) => println!("pak: {why}"),
                None => { rc |= cmd_install(&name, dry); }
            },
            Ok(None) => { println!("pak: {name} not found in sources"); rc = 1; }
            Err(e) => { eprintln!("pak: {name}: {e}"); rc = 1; }
        }
    }
    rc
}
const USAGE: &str = "pak — one CLI over open package sources. No other manager required.\n\n  pak doctor | setup-path | version\n  pak search <pkg>\n  pak install <pkg> [--dry-run]\n  pak outdated\n  pak pin <pkg>[@version] | unpin <pkg> | pins\n  pak update [pkg] [--except <pkg>] [--dry-run]\n  pak update pak | self-update [--repo owner/repo] [--dry-run]\n  pak source list | remove <url>   (custom sources: not supported yet)\n  pak uninstall <pkg>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli::parse(&args) {
        Ok(cmd) => ExitCode::from(run(cmd) as u8),
        Err(e) => { eprintln!("pak: {e}"); ExitCode::from(2) }
    }
}

fn run(cmd: cli::Cmd) -> i32 {
    use cli::Cmd;
    match cmd {
        Cmd::Help => { println!("{USAGE}"); 0 }
        Cmd::Version => { println!("pak {VERSION}"); 0 }
        Cmd::Doctor => cmd_doctor(),
        Cmd::SetupPath => cmd_setup_path(),
        Cmd::Search(p) => cmd_search(&p),
        Cmd::Install { pkg, dry } => cmd_install(&pkg, dry),
        Cmd::Outdated => cmd_outdated(),
        Cmd::SelfUpdate { repo, dry } => cmd_self_update(repo.as_deref(), dry),
        Cmd::Update { only, except, dry } => cmd_update(only.as_deref(), &except, dry),
        Cmd::Pin(spec) => report(config::pin(&home(), &spec)),
        Cmd::Unpin(spec) => report(config::unpin(&home(), &spec)),
        Cmd::Pins => { println!("{}", serde_json::to_string_pretty(&load().pins).unwrap()); 0 }
        Cmd::SourceAdd(url) => report(config::source_add(&url)),
        Cmd::SourceRemove(url) => report(config::source_remove(&home(), &url)),
        Cmd::SourceList => {
            let cfg = load();
            println!("{}", if cfg.sources.is_empty() { "pak: no custom sources".into() }
                           else { format!("(not used yet)\n{}", cfg.sources.join("\n")) }); 0
        }
        Cmd::Uninstall(pkg) => report(files::uninstall(&home(), &pkg)),
    }
}

fn report(r: Result<String, String>) -> i32 {
    match r {
        Ok(m) => { println!("pak: {m}"); 0 }
        Err(e) => { eprintln!("pak: {e}"); 1 }
    }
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

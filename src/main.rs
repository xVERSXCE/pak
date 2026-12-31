//! pak — native client for open package sources.
//! Reads Scoop bucket manifests (Unlicense/MIT), winget-pkgs manifests (MIT),
//! and the npm / PyPI / crates.io registries directly.
//! No winget, Scoop, Chocolatey, npm, pip or cargo needs to be
//! installed for pak to work.
//! Installs verify SHA-256 when the manifest provides one and drop a shim
//! into ~/.pak/shims — the single folder that goes on PATH once.
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

mod cli;
mod config;
mod files;
mod install;
mod net;
mod release;
mod selfupdate;
mod sources;
mod userpath;
use config::Config;

fn home() -> PathBuf {
    home_override(std::env::var_os("PAK_HOME")).unwrap_or_else(|| dirs_home().join(".pak"))
}
/// An empty PAK_HOME counts as unset, as in install.ps1; it would mean "here".
fn home_override(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}
#[cfg(test)]
mod home_tests {
    #[test] fn an_empty_pak_home_counts_as_unset() {
        assert_eq!(super::home_override(Some("".into())), None);
        assert_eq!(super::home_override(Some("x".into())), Some("x".into()));
    }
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
fn get_json(url: &str) -> Result<serde_json::Value, String> {
    net::json(&net::http, url).map_err(|e| e.to_string())
}

// ---------- commands ----------
fn cmd_doctor() -> i32 {
    let cfg = config::load(&home());
    println!("pak home: {}", home().display());
    let on_path = std::env::var("PATH").unwrap_or_default().contains(&shims().to_string_lossy().to_string());
    println!("shims:    {} ({})", shims().display(), if on_path { "on PATH" } else { "NOT on PATH — run: pak setup-path" });
    println!("sources:  scoop-main, scoop-extras, winget-pkgs, npm, PyPI, crates.io (custom sources: not supported yet)");
    match cfg {
        Ok(c) => println!("installed: {}   pins: {}", c.installed.len(), c.pins.len()),
        Err(e) => { println!("config:   PROBLEM - {e}"); return 1; }
    }
    println!("no other package manager required.");
    0
}
fn cmd_setup_path() -> i32 {
    if let Err(e) = fs::create_dir_all(shims()) { eprintln!("pak: {e}"); return 1; }
    if !cfg!(windows) {
        println!("pak: add to your shell profile:\n  export PATH=\"{}:$PATH\"", shims().display());
        return 0;
    }
    match userpath::add_to_path(userpath::ENVIRONMENT, &shims().to_string_lossy()) {
        Ok(said) => { println!("pak: shims {said} - open a new terminal"); 0 }
        Err(e) => { eprintln!("pak: {e}"); 1 }
    }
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
const VERSION: &str = env!("CARGO_PKG_VERSION");
fn cmd_self_update(repo: Option<&str>, dry: bool) -> i32 {
    let exe = match std::env::current_exe() { Ok(e) => e, Err(e) => { eprintln!("pak: {e}"); return 1; } };
    match selfupdate::self_update(&home(), &net::http, repo, dry, VERSION, &exe, release::RELEASE_KEY) {
        Ok(()) => 0,
        Err(e) => { eprintln!("pak: {e}"); 1 }
    }
}
fn cmd_outdated() -> i32 {
    let cfg = load();
    // pak checks itself first.
    match cfg.self_repo.clone().or_else(|| std::env::var("PAK_REPO").ok()) {
        Some(repo) => match get_json(&selfupdate::release_url(&repo)) {
            Ok(rel) => {
                let latest = rel["tag_name"].as_str().unwrap_or("?").trim_start_matches('v');
                if release::parse_version(latest) > release::parse_version(VERSION) {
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
        Cmd::Install { pkg, dry } => install::run_install(&home(), &net::http, &pkg, dry),
        Cmd::Outdated => cmd_outdated(),
        Cmd::SelfUpdate { repo, dry } => cmd_self_update(repo.as_deref(), dry),
        Cmd::Update { only, except, dry } =>
            install::update(&home(), &net::http, only.as_deref(), &except, dry),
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

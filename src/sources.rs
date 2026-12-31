//! Package sources: Scoop buckets (installable) and search-only indexes.
use crate::files::valid_name;
use crate::net::{self, Fetch, FetchError};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, Clone)]
pub struct ScoopManifest {
    pub version: String,
    #[serde(default)] pub description: Option<String>,
    #[serde(default)] url: Option<serde_json::Value>,
    #[serde(default)] hash: Option<serde_json::Value>,
    #[serde(default)] architecture: Option<serde_json::Value>,
    #[serde(default)] bin: Option<serde_json::Value>,
    #[serde(default)] installer: Option<serde_json::Value>,
    #[serde(default)] innosetup: Option<serde_json::Value>,
    #[serde(default)] pub persist: Option<serde_json::Value>,
}
impl ScoopManifest {
    pub fn artifact(&self) -> Option<(String, Option<String>)> {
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
    /// True if Scoop would run a setup program or script for this package.
    pub fn runs_installer(&self) -> bool {
        let arch = if cfg!(target_arch = "x86_64") { "64bit" } else { "arm64" };
        let per_arch = self.architecture.as_ref().and_then(|a| a.get(arch))
            .is_some_and(|a| a.get("installer").is_some() || a.get("innosetup").is_some());
        per_arch || self.installer.is_some()
            || self.innosetup.as_ref().is_some_and(|v| v.as_bool() != Some(false))
    }
    /// (exe path in the artifact, shim name). Scoop's bin entries are either
    /// "app.exe" or ["app.exe", "alias", ...]; the alias is the command name
    /// users type, so it decides the shim name when present.
    pub fn bins(&self) -> Vec<(String, String)> {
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

pub const BUCKETS: &[(&str, &str)] = &[
    ("scoop-main", "https://raw.githubusercontent.com/ScoopInstaller/Main/master/bucket"),
    ("scoop-extras", "https://raw.githubusercontent.com/ScoopInstaller/Extras/master/bucket"),
];

/// Ok(None) only if every bucket answered that it does not have the name.
pub fn scoop_manifest(fetch: Fetch, name: &str) -> Result<Option<(String, ScoopManifest)>, String> {
    if !valid_name(name) { return Ok(None); }
    for (label, base) in BUCKETS {
        match net::text(fetch, &format!("{base}/{name}.json")) {
            Ok(text) => return serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map(|m| Some((label.to_string(), m)))
                .map_err(|e| format!("{label}: manifest for {name} is unreadable: {e}")),
            Err(FetchError::NotFound) => {}
            Err(e) => return Err(format!("cannot reach {label}: {e}")),
        }
    }
    Ok(None)
}

pub fn url_encode(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' =>
            (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}

/// Numeric-segment order, so 1.10 sorts after 1.9.
fn newest<'a>(versions: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let key = |s: &str| s.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    versions.max_by(|a, b| key(a).cmp(&key(b)).then(a.cmp(b)))
}

type Hit = (String, String, String);

/// winget catalog search via the public winget.run index, so a bare name
/// finds the full package ID (searching "pawnio" finds "namazso.PawnIO").
/// Search only for now: installs still come from Scoop manifests.
fn winget_search(fetch: Fetch, pkg: &str) -> Result<Vec<Hit>, FetchError> {
    let url = format!("https://api.winget.run/v2/packages?query={}&take=10", url_encode(pkg));
    let v = net::json(fetch, &url)?;
    let pkgs = v["Packages"].as_array().or_else(|| v["packages"].as_array());
    let Some(pkgs) = pkgs else { return Ok(vec![]) };
    let needle = pkg.to_lowercase();
    Ok(pkgs.iter().filter_map(|p| {
        let id = p["Id"].as_str().or_else(|| p["id"].as_str())?.to_string();
        let latest = if p["Latest"].is_object() { &p["Latest"] } else { &p["latest"] };
        let name = latest["Name"].as_str().or_else(|| latest["name"].as_str())
            .unwrap_or("").to_string();
        // The index does fuzzy text search; keep only hits whose ID or name
        // actually contains what was typed, so results stay honest.
        if !id.to_lowercase().contains(&needle)
            && !name.to_lowercase().contains(&needle) { return None; }
        let versions = p["Versions"].as_array().or_else(|| p["versions"].as_array());
        let version = versions.and_then(|vs| newest(vs.iter().filter_map(|x| x.as_str())))
            .unwrap_or("?").to_string();
        let desc = latest["Description"].as_str()
            .or_else(|| latest["description"].as_str()).unwrap_or("").to_string();
        Some((id, version, desc))
    }).take(5).collect())
}

/// Exact winget ID lookup in the official winget-pkgs repo, so
/// `pak search namazso.PawnIO` matches the ID even when the fuzzy
/// index above is stale and does not know the package yet.
fn winget_id_lookup(fetch: Fetch, id: &str) -> Result<Hit, FetchError> {
    let Some((publisher, rest)) = id.split_once('.').filter(|_| valid_name(id)) else {
        return Err(FetchError::NotFound);
    };
    let first = publisher.chars().next().ok_or(FetchError::NotFound)?.to_lowercase();
    let path = format!("manifests/{first}/{publisher}/{}", rest.replace('.', "/"));
    let v = net::json(fetch,
        &format!("https://api.github.com/repos/microsoft/winget-pkgs/contents/{path}"))?;
    let latest = v.as_array().and_then(|a| newest(a.iter()
        .filter(|e| e["type"].as_str() == Some("dir"))
        .filter_map(|e| e["name"].as_str()))).ok_or(FetchError::NotFound)?.to_string();
    // Best-effort description from the en-US locale manifest.
    let locale = format!("https://raw.githubusercontent.com/microsoft/\
        winget-pkgs/master/{path}/{latest}/{id}.locale.en-US.yaml");
    let desc = net::text(fetch, &locale).ok()
        .and_then(|text| text.lines()
            .find_map(|l| l.strip_prefix("ShortDescription:"))
            .map(|s| s.trim().trim_matches('"').to_string()))
        .unwrap_or_default();
    Ok((id.to_string(), latest, desc))
}

#[derive(Default)]
pub struct SearchResult {
    pub lines: Vec<String>,
    pub unreachable: Vec<&'static str>,
}

pub fn search(fetch: Fetch, pkg: &str) -> SearchResult {
    let mut r = SearchResult::default();
    let mut seen: Vec<String> = vec![];
    let mut winget_down = false;
    if pkg.contains('.') {
        match winget_id_lookup(fetch, pkg) {
            Ok((id, version, desc)) => {
                r.lines.push(format!("[winget] {id} {version} — {desc}"));
                seen.push(id.to_lowercase());
            }
            Err(FetchError::NotFound) => {}
            Err(_) => winget_down = true,
        }
    }
    match winget_search(fetch, pkg) {
        Ok(hits) => for (id, version, desc) in hits {
            if seen.contains(&id.to_lowercase()) { continue; }
            r.lines.push(format!("[winget] {id} {version} — {desc}"));
        },
        Err(FetchError::NotFound) => {}
        Err(_) => winget_down = true,
    }
    if winget_down { r.unreachable.push("winget"); }
    match scoop_manifest(fetch, pkg) {
        Ok(Some((src, m))) => r.lines.push(format!("[{src}] {pkg} {} — {}", m.version,
                                                   m.description.unwrap_or_default())),
        Ok(None) => {}
        Err(_) => r.unreachable.push("scoop"),
    }
    // Registries take the name as part of the URL path.
    let q = url_encode(pkg);
    type Pick = fn(&serde_json::Value) -> Option<(&str, &str)>;
    let registries: [(&'static str, String, Pick); 5] = [
        ("npm", format!("https://registry.npmjs.org/{q}"), |v|
            Some((v["dist-tags"]["latest"].as_str()?, v["description"].as_str().unwrap_or("")))),
        ("pypi", format!("https://pypi.org/pypi/{q}/json"), |v|
            Some((v["info"]["version"].as_str()?, v["info"]["summary"].as_str().unwrap_or("")))),
        ("crates", format!("https://crates.io/api/v1/crates/{q}"), |v|
            Some((v["crate"]["max_version"].as_str()?, v["crate"]["description"].as_str().unwrap_or("")))),
        ("brew", format!("https://formulae.brew.sh/api/formula/{q}.json"), |v|
            Some((v["versions"]["stable"].as_str()?, v["desc"].as_str().unwrap_or("")))),
        ("brew-cask", format!("https://formulae.brew.sh/api/cask/{q}.json"), |v|
            Some((v["version"].as_str()?, v["desc"].as_str().unwrap_or("")))),
    ];
    for (label, url, pick) in registries {
        match net::json(fetch, &url) {
            Ok(v) => if let Some((version, desc)) = pick(&v) {
                r.lines.push(format!("[{label}] {pkg} {version} — {desc}"));
            },
            Err(FetchError::NotFound) => {}
            Err(_) => r.unreachable.push(label),
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::tests::{fake, offline};

    #[test] fn bug09_search_shows_newest_version_whatever_the_order() {
        let body = br#"{"Packages":[{"Id":"Microsoft.VisualStudioCode",
            "Versions":["1.76.2","1.9.0","1.56.0"],"Latest":{"Name":"VS Code"}}]}"#;
        let f = fake(vec![("https://api.winget.run/v2/packages?query=visualstudiocode&take=10"
                           .into(), body.to_vec())]);
        assert_eq!(winget_search(&f, "visualstudiocode").unwrap()[0].1, "1.76.2");
    }
    #[test] fn bug10_offline_is_not_reported_as_missing() {
        assert!(scoop_manifest(&offline, "jq").err().unwrap().contains("cannot reach"));
        assert!(scoop_manifest(&fake(vec![]), "jq").unwrap().is_none());
        assert!(search(&offline, "jq").unreachable.contains(&"scoop"));
        assert!(search(&fake(vec![]), "jq").unreachable.is_empty());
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
    #[test] fn url_encoding_keeps_package_ids() {
        assert_eq!(url_encode("namazso.PawnIO"), "namazso.PawnIO");
        assert_eq!(url_encode("a b+c"), "a%20b%2Bc");
    }
}

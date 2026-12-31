//! HTTP. "Not there" and "could not ask" are different answers.
use std::io::Read;

#[derive(Debug)]
pub enum FetchError { NotFound, Unreachable(String) }
impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self { FetchError::NotFound => write!(f, "not found (HTTP 4xx)"),
                     FetchError::Unreachable(e) => write!(f, "{e}") }
    }
}

/// How commands reach the network; tests pass their own.
pub type Fetch<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, FetchError>;

const LIMIT: u64 = 512 * 1024 * 1024;

fn agent() -> ureq::Agent {
    // Respect HTTPS_PROXY/HTTP_PROXY (corporate networks, sandboxes).
    let proxy = std::env::var("HTTPS_PROXY").or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY")).or_else(|_| std::env::var("http_proxy")).ok();
    match proxy.and_then(|p| ureq::Proxy::new(&p).ok()) {
        Some(p) => ureq::AgentBuilder::new().proxy(p).build(),
        None => ureq::AgentBuilder::new().build(),
    }
}

/// 403/407/429 mean rate limit or proxy trouble, not a missing package.
fn status_means_missing(code: u16) -> bool {
    (400..500).contains(&code) && !matches!(code, 403 | 407 | 408 | 429)
}

pub fn http(url: &str) -> Result<Vec<u8>, FetchError> {
    let resp = agent().get(url).set("User-Agent", "pak/0.2").call().map_err(|e| {
        if std::env::var("PAK_DEBUG").is_ok() { eprintln!("pak debug: {url}: {e}"); }
        match e {
            ureq::Error::Status(code, _) if status_means_missing(code) => FetchError::NotFound,
            e => FetchError::Unreachable(e.to_string()),
        }
    })?;
    let mut buf = Vec::new();
    resp.into_reader().take(LIMIT + 1).read_to_end(&mut buf)
        .map_err(|e| FetchError::Unreachable(e.to_string()))?;
    if buf.len() as u64 > LIMIT {
        return Err(FetchError::Unreachable("download is larger than 512 MB".into()));
    }
    Ok(buf)
}

pub fn text(fetch: Fetch, url: &str) -> Result<String, FetchError> {
    String::from_utf8(fetch(url)?).map_err(|e| FetchError::Unreachable(e.to_string()))
}
pub fn json(fetch: Fetch, url: &str) -> Result<serde_json::Value, FetchError> {
    serde_json::from_slice(&fetch(url)?).map_err(|e| FetchError::Unreachable(e.to_string()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    /// Offline stand-in: known URLs answer, everything else is a 404.
    pub fn fake(pages: Vec<(String, Vec<u8>)>) -> impl Fn(&str) -> Result<Vec<u8>, FetchError> {
        move |url| pages.iter().find(|p| p.0 == url).map(|p| p.1.clone()).ok_or(FetchError::NotFound)
    }
    pub fn offline(_: &str) -> Result<Vec<u8>, FetchError> {
        Err(FetchError::Unreachable("connection refused".into()))
    }
    #[test] fn bug10_only_real_4xx_means_missing() {
        assert!(status_means_missing(404));
        for c in [403, 429, 500, 503] { assert!(!status_means_missing(c), "{c}"); }
    }
}

//! Signed release manifests (Ed25519). Also compiled into tools/pak-sign, so
//! signer and verifier share one format. install.ps1 implements the same.
//!
//!   <asset>.release       exactly four lines, each ending in "\n":
//!                         product=pak / version=X.Y.Z / asset=<name> / sha256=<hex>
//!   <asset>.release.sig   128 hex digits: signature over the release file's bytes
//! Not "<asset>.manifest": Windows reads that name beside an .exe as an
//! application manifest and refuses to start the program.
use ed25519_dalek::{Signature, VerifyingKey};

/// The only key releases are accepted from (64 hex digits). Empty means no
/// key is pinned yet and every update is refused. `pak-sign keygen` prints the
/// value; install.ps1 holds the same one.
pub const RELEASE_KEY: &str = "4ff43aac9d52f4c3c9e0af57bb248344de2f9835dd2cdb9929ed6569b34bde4b";
pub const NOT_PINNED: &str = "no release key is pinned in this build yet, so no release \
                              can be verified. Nothing installed.";
/// Releases older than this are refused whatever is installed. Raise it, and
/// $minimumVersion in install.ps1, with every security fix.
pub const MINIMUM_VERSION: &str = "0.2.2";
const MAX_MANIFEST: usize = 1024;

pub fn hex_decode<const N: usize>(s: &[u8]) -> Option<[u8; N]> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'), b'a'..=b'f' => Some(c - b'a' + 10), _ => None };
    if s.len() != N * 2 { return None; }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(s.chunks(2)) {
        *byte = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// MAJOR.MINOR.PATCH, compared as numbers. Nothing else is accepted.
pub fn parse_version(s: &str) -> Option<[u64; 3]> {
    let mut out = [0; 3];
    let mut parts = s.split('.');
    for slot in &mut out {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 9 || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit()) { return None; }
        *slot = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

pub fn render(version: &str, asset: &str, sha256: &str) -> String {
    format!("product=pak\nversion={version}\nasset={asset}\nsha256={sha256}\n")
}

/// Strict verification: canonical S, no small-order points, canonical key.
pub fn verify_signature(key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let Ok(k) = VerifyingKey::from_bytes(key) else { return false };
    k.to_edwards().compress().to_bytes() == *key
        && k.verify_strict(message, &Signature::from_bytes(signature)).is_ok()
}

#[derive(Debug)]
pub struct Manifest { pub version: [u64; 3], pub version_text: String, pub sha256: String }

/// Checks the signature first and only then reads the manifest.
pub fn verify(key_hex: &str, manifest: &[u8], signature: &[u8], asset: &str)
    -> Result<Manifest, String>
{
    if key_hex.is_empty() { return Err(NOT_PINNED.into()); }
    let key = hex_decode::<32>(key_hex.as_bytes()).ok_or("the pinned release key is malformed")?;
    let signed = hex_decode::<64>(signature.trim_ascii())
        .is_some_and(|s| manifest.len() <= MAX_MANIFEST && verify_signature(&key, manifest, &s));
    if !signed { return Err("bad release signature - refusing to install".into()); }
    let bad = || "malformed release manifest - refusing to install".to_string();
    let text = std::str::from_utf8(manifest).map_err(|_| bad())?;
    let lines: Vec<&str> = text.split('\n').collect();
    let [product, version, name, sha256, ""] = lines[..] else { return Err(bad()) };
    let field = |line: &'static str, value| -> Option<&str> { str::strip_prefix(value, line) };
    if field("product=", product).ok_or_else(bad)? != "pak" {
        return Err("manifest is for another product - refusing to install".into());
    }
    if field("asset=", name).ok_or_else(bad)? != asset {
        return Err(format!("manifest is not for {asset} - refusing to install"));
    }
    let version_text = field("version=", version).ok_or_else(bad)?;
    let version = parse_version(version_text).ok_or_else(bad)?;
    let sha256 = field("sha256=", sha256).ok_or_else(bad)?;
    hex_decode::<32>(sha256.as_bytes()).ok_or_else(bad)?;
    Ok(Manifest { version, version_text: version_text.into(), sha256: sha256.into() })
}

/// File names of the signed metadata beside `<asset>`: (release, signature).
pub fn metadata_names(asset: &str) -> (String, String) {
    (format!("{asset}.release"), format!("{asset}.release.sig"))
}

#[cfg(test)]
mod tests {
    use super::metadata_names;

    #[test]
    fn metadata_names_are_not_sxs_manifests() {
        let (meta, sig) = metadata_names("pak-windows-x86_64.exe");
        assert_eq!(meta, "pak-windows-x86_64.exe.release");
        assert_eq!(sig, "pak-windows-x86_64.exe.release.sig");
        // Windows treats <exe>.manifest beside an exe as a side-by-side manifest.
        for name in [&meta, &sig] {
            assert!(!name.ends_with(".manifest") && !name.ends_with(".manifest.sig"), "{name}");
        }
    }
}

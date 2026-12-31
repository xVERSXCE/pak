//! pak-sign: creates the release signing key and signs releases.
//! The private key exists on disk only encrypted (Argon2id + ChaCha20-Poly1305),
//! outside any repository, and is never printed.
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "../../../src/release.rs"]
mod release;

const HEADER: &str = "pak-release-key-v1";

fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut out = [0; N];
    getrandom::getrandom(&mut out).map_err(|e| format!("no randomness: {e}"))?;
    Ok(out)
}
fn cipher(passphrase: &str, salt: &[u8]) -> Result<ChaCha20Poly1305, String> {
    let params = Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| e.to_string())?;
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key).map_err(|e| e.to_string())?;
    Ok(ChaCha20Poly1305::new(&key.into()))
}

fn seal(seed: &[u8; 32], passphrase: &str) -> Result<String, String> {
    let (salt, nonce) = (random::<16>()?, random::<12>()?);
    let sealed = cipher(passphrase, &salt)?.encrypt(Nonce::from_slice(&nonce), &seed[..])
        .map_err(|_| "encryption failed")?;
    Ok(format!("{HEADER}\n{}\n{}\n{}\n", hex(&salt), hex(&nonce), hex(&sealed)))
}

fn open(file: &str, passphrase: &str) -> Result<SigningKey, String> {
    let bad = || "not a pak release key file".to_string();
    let l: Vec<&str> = file.lines().collect();
    if l.len() != 4 || l[0] != HEADER { return Err(bad()); }
    let salt = release::hex_decode::<16>(l[1].as_bytes()).ok_or_else(bad)?;
    let nonce = release::hex_decode::<12>(l[2].as_bytes()).ok_or_else(bad)?;
    let sealed = release::hex_decode::<48>(l[3].as_bytes()).ok_or_else(bad)?;
    let seed = cipher(passphrase, &salt)?.decrypt(Nonce::from_slice(&nonce), &sealed[..])
        .map_err(|_| "wrong passphrase (or damaged key file)")?;
    Ok(SigningKey::from_bytes(&seed.try_into().map_err(|_| bad())?))
}

/// A key inside a repository is one `git add .` away from being public.
fn outside_repository(path: &Path) -> Result<PathBuf, String> {
    let full = std::path::absolute(path).map_err(|e| e.to_string())?;
    match full.ancestors().skip(1).find(|a| a.join(".git").exists()) {
        Some(repo) => Err(format!("{} is inside the repository {} - keep the key outside",
                                  full.display(), repo.display())),
        None => Ok(full),
    }
}

/// Writes <file>.release and <file>.release.sig.
fn sign(key: &SigningKey, version: &str, file: &Path) -> Result<(), String> {
    release::parse_version(version).ok_or("the version must be X.Y.Z")?;
    let name = file.file_name().and_then(|n| n.to_str()).ok_or("bad file name")?;
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let manifest = release::render(version, name, &hex(&Sha256::digest(&bytes)));
    let signature = hex(&key.sign(manifest.as_bytes()).to_bytes());
    // Check with the very code pak.exe uses.
    release::verify(&hex(key.verifying_key().as_bytes()), manifest.as_bytes(),
                    signature.as_bytes(), name)?;
    let (meta, sig) = release::metadata_names(name);
    fs::write(file.with_file_name(meta), manifest).map_err(|e| e.to_string())?;
    fs::write(file.with_file_name(sig), signature).map_err(|e| e.to_string())
}

fn ask(prompt: &str) -> Result<String, String> {
    rpassword::prompt_password(prompt).map_err(|e| format!("cannot read the passphrase: {e}"))
}

fn run(mut args: Vec<String>) -> Result<(), String> {
    let mut option = |name: &str| -> Option<String> {
        let i = args.iter().position(|a| a == name)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    let key_path = option("--key").map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".pak-signing").join("release.key")))
        .ok_or("no home folder; pass --key <file>")?;
    let version = option("--version");
    let key_path = outside_repository(&key_path)?;
    let load = || -> Result<SigningKey, String> {
        let file = fs::read_to_string(&key_path)
            .map_err(|e| format!("{}: {e} (create it with: keygen)", key_path.display()))?;
        open(&file, &ask("Passphrase: ")?)
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["keygen"] => {
            if key_path.exists() {
                return Err(format!("{} exists already; it is not overwritten", key_path.display()));
            }
            let passphrase = ask("New passphrase (12+ characters): ")?;
            if passphrase.chars().count() < 12 { return Err("passphrase too short".into()); }
            if ask("Repeat it: ")? != passphrase { return Err("the two entries differ".into()); }
            let seed = random::<32>()?;
            let file = seal(&seed, &passphrase)?;
            if let Some(dir) = key_path.parent() { fs::create_dir_all(dir).map_err(|e| e.to_string())?; }
            fs::OpenOptions::new().write(true).create_new(true).open(&key_path)
                .and_then(|mut f| f.write_all(file.as_bytes())).map_err(|e| e.to_string())?;
            println!("Encrypted private key: {}\nBack it up; without it or the passphrase you \
                      cannot publish updates.\nPublic key (put into src/release.rs and \
                      install.ps1):\n{}", key_path.display(),
                     hex(SigningKey::from_bytes(&seed).verifying_key().as_bytes()));
            Ok(())
        }
        ["pubkey"] => { println!("{}", hex(load()?.verifying_key().as_bytes())); Ok(()) }
        ["sign", file] => {
            let version = version.ok_or("sign needs --version X.Y.Z")?;
            let key = load()?;
            if hex(key.verifying_key().as_bytes()) != release::RELEASE_KEY {
                return Err("this key is not the one pinned in src/release.rs; nothing signed".into());
            }
            sign(&key, &version, Path::new(file))?;
            println!("signed {file} as v{version}");
            Ok(())
        }
        _ => Err("usage: pak-sign keygen | pubkey | sign --version X.Y.Z <file>  [--key <file>]".into()),
    }
}

fn main() {
    if let Err(e) = run(std::env::args().skip(1).collect()) {
        eprintln!("pak-sign: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pak-sign-test-{}-{tag}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    }
    #[test] fn key_file_needs_the_passphrase_and_hides_the_seed() {
        let seed = [9; 32];
        let file = seal(&seed, "correct horse battery").unwrap();
        assert!(!file.contains(&hex(&seed)));
        assert_eq!(open(&file, "correct horse battery").unwrap().to_bytes(), seed);
        assert!(open(&file, "wrong horse battery!").is_err());
        let last = file.trim_end().chars().last().unwrap();
        let tampered = format!("{}{}\n", &file.trim_end()[..file.trim_end().len() - 1],
                               if last == '0' { '1' } else { '0' });
        assert!(open(&tampered, "correct horse battery").is_err());
    }
    #[test] fn signed_files_verify_with_the_shared_code() {
        let dir = temp("sign");
        let exe = dir.join("pak-windows-x86_64.exe");
        fs::write(&exe, "program").unwrap();
        let key = SigningKey::from_bytes(&[3; 32]);
        sign(&key, "1.2.3", &exe).unwrap();
        let (meta, sig) = release::metadata_names("pak-windows-x86_64.exe");
        let read = |f: &str| fs::read(dir.join(f)).unwrap();
        let m = release::verify(&hex(key.verifying_key().as_bytes()), &read(meta.as_str()),
                                &read(sig.as_str()), "pak-windows-x86_64.exe").unwrap();
        assert_eq!(m.version, [1, 2, 3]);
        assert!(sign(&key, "1.2", &exe).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn keys_inside_a_repository_are_refused() {
        let dir = temp("repo");
        fs::create_dir_all(dir.join(".git")).unwrap();
        assert!(outside_repository(&dir.join("sub/release.key")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

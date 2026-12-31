//! Test helper for tests/install.tests.ps1: signs with a throwaway key derived
//! from one repeated byte. Not part of any release.
//!   testsign <byte> <manifest-file>   prints: <public key> <signature>
use ed25519_dalek::{Signer, SigningKey};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let key = SigningKey::from_bytes(&[args[0].parse::<u8>().expect("byte"); 32]);
    let message = std::fs::read(&args[1]).expect("manifest file");
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    println!("{} {}", hex(key.verifying_key().as_bytes()), hex(&key.sign(&message).to_bytes()));
}

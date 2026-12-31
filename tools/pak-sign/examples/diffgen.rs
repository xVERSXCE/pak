//! Test helper for tests/ed25519.tests.ps1: prints verification cases, each with
//! the verdict of the code pak.exe uses, so the PowerShell verifier can be
//! compared against it. All keys are throwaway, derived from the given seed.
//!   diffgen <seed> <rounds>      lines: label key message signature ok|no
use curve25519_dalek::constants::{ED25519_BASEPOINT_POINT as B, EIGHT_TORSION};
use curve25519_dalek::Scalar;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha512};

#[allow(dead_code)]
#[path = "../../../src/release.rs"]
mod release;

struct Rng { seed: u64, n: u64 }
impl Rng {
    fn block(&mut self) -> [u8; 64] {
        self.n += 1;
        Sha512::digest([self.seed.to_le_bytes(), self.n.to_le_bytes()].concat()).into()
    }
    fn array(&mut self) -> [u8; 32] { self.block()[..32].try_into().unwrap() }
    fn scalar(&mut self) -> Scalar { Scalar::from_bytes_mod_order_wide(&self.block()) }
    fn below(&mut self, n: usize) -> usize {
        u64::from_le_bytes(self.block()[..8].try_into().unwrap()) as usize % n
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < len { out.extend_from_slice(&self.block()); }
        out.truncate(len);
        out
    }
}

fn hex(b: &[u8]) -> String {
    if b.is_empty() { return "-".into(); }
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn emit(label: &str, key: &[u8], msg: &[u8], sig: &[u8]) {
    let ok = match (<[u8; 32]>::try_from(key), <[u8; 64]>::try_from(sig)) {
        (Ok(k), Ok(s)) => release::verify_signature(&k, msg, &s),
        _ => false,
    };
    println!("{label} {} {} {} {}", hex(key), hex(msg), hex(sig), if ok { "ok" } else { "no" });
}
fn flip(b: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut out = b.to_vec();
    let bit = rng.below(out.len() * 8);
    out[bit / 8] ^= 1 << (bit % 8);
    out
}
fn challenge(r: &[u8], a: &[u8], msg: &[u8]) -> Scalar {
    Scalar::from_bytes_mod_order_wide(&Sha512::digest([r, a, msg].concat()).into())
}
/// S + L, which a lax verifier treats like S.
fn add_order(s: &[u8]) -> Vec<u8> {
    let mut l = (Scalar::ZERO - Scalar::ONE).to_bytes();
    l[0] += 1;
    let mut carry = 0u16;
    s.iter().zip(l).map(|(&a, b)| {
        let v = a as u16 + b as u16 + carry;
        carry = v >> 8;
        v as u8
    }).collect()
}
/// Encodings with y >= p, or x = 0 with the sign bit set.
fn non_canonical() -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    for low in 0..19u8 {
        for sign in [0u8, 0x80] {
            let mut e = [0xff; 32];
            e[0] = 0xed + low; // p = 2^255 - 19
            e[31] = 0x7f | sign;
            out.push(e);
        }
    }
    let mut identity = [0; 32];
    identity[0] = 1;
    identity[31] = 0x80;
    let mut order_two = [0xff; 32];
    order_two[0] = 0xec;
    out.push(identity);
    out.push(order_two);
    out
}

fn main() {
    let args: Vec<u64> = std::env::args().skip(1).map(|a| a.parse().expect("number")).collect();
    let rng = &mut Rng { seed: args[0], n: 0 };

    for round in 0..args[1] {
        let signing = SigningKey::from_bytes(&rng.array());
        let key = signing.verifying_key().to_bytes();
        let len = if round % 10 == 9 { 1000 + rng.below(4000) } else { rng.below(200) };
        let msg = rng.bytes(len);
        let sig = signing.sign(&msg).to_bytes();
        emit("valid", &key, &msg, &sig);
        emit("flip-sig", &key, &msg, &flip(&sig, rng));
        let other_msg = if msg.is_empty() { vec![0] } else { flip(&msg, rng) };
        emit("flip-msg", &key, &other_msg, &sig);
        emit("flip-key", &flip(&key, rng), &msg, &sig);
        let other = SigningKey::from_bytes(&rng.array()).verifying_key().to_bytes();
        emit("wrong-key", &other, &msg, &sig);
        emit("s-plus-L", &key, &msg, &[&sig[..32], &add_order(&sig[32..])].concat());
        emit("s-random", &key, &msg, &[&sig[..32], &rng.array()[..]].concat());
        emit("garbage", &rng.array(), &msg, &rng.block());
        let cut = rng.below(64);
        emit("sig-short", &key, &msg, &sig[..cut]);
        emit("sig-long", &key, &msg, &[&sig[..], &[0u8][..]].concat());
        emit("key-short", &key[..rng.below(32)], &msg, &sig);
        emit("key-long", &[&key[..], &[0u8][..]].concat(), &msg, &sig);

        // Keys and R with a small-order component, signed by hand.
        let (a, t) = (rng.scalar(), EIGHT_TORSION[1 + rng.below(7)]);
        let mixed = (B * a + t).compress().to_bytes();
        let r = rng.scalar();
        let big_r = (B * r).compress().to_bytes();
        let s = r + challenge(&big_r, &mixed, &msg) * a;
        emit("mixed-key", &mixed, &msg, &[big_r, s.to_bytes()].concat());
        let plain = (B * a).compress().to_bytes();
        let mixed_r = (B * r + t).compress().to_bytes();
        let s = r + challenge(&mixed_r, &plain, &msg) * a;
        emit("mixed-r", &plain, &msg, &[mixed_r, s.to_bytes()].concat());
        // Torsion parts that cancel: valid although both points are mixed.
        for _ in 0..200 {
            let r = rng.scalar();
            let guess = EIGHT_TORSION[rng.below(8)];
            let big_r = (B * r + guess).compress().to_bytes();
            let k = challenge(&big_r, &mixed, &msg);
            // s*B - k*(a*B + t) == r*B + guess  needs  guess == -k*t
            if guess == -(t * k) {
                emit("mixed-both", &mixed, &msg, &[big_r, (r + k * a).to_bytes()].concat());
                break;
            }
        }
    }

    // Small-order and non-canonical points, as key and as R.
    let msg = b"pak".to_vec();
    let a = rng.scalar();
    let plain = (B * a).compress().to_bytes();
    let mut odd: Vec<(&str, [u8; 32])> =
        EIGHT_TORSION.iter().map(|t| ("small", t.compress().to_bytes())).collect();
    odd.extend(non_canonical().into_iter().map(|e| ("noncanon", e)));
    for (kind, point) in &odd {
        let r = rng.scalar();
        let big_r = (B * r).compress().to_bytes();
        emit(&format!("{kind}-key"), point, &msg, &[big_r, r.to_bytes()].concat());
        let s = challenge(point, &plain, &msg) * a;
        emit(&format!("{kind}-r"), &plain, &msg, &[*point, s.to_bytes()].concat());
        for (_, r_point) in odd.iter().take(8) {
            emit(&format!("{kind}-key-small-r"), point, &msg, &[*r_point, [0; 32]].concat());
        }
    }
}

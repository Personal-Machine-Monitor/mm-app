//! Signed requests to mm-core (ADR 0017), the desktop app's copy of core/src/api/sign.rs: the
//! token never leaves this process, and a reply counts only if mm-core signed it. The test
//! vector is the same as core's; change both or neither.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub const PROOF: &str = "x-mm-proof";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn keyed(token: &str) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("HMAC takes any key length")
}

fn request_text(method: &str, path: &str, ts_ms: i64, nonce: &str, body: &[u8]) -> String {
    let body = hex(&Sha256::digest(body));
    format!("mm-req\n{method}\n{path}\n{ts_ms}\n{nonce}\n{body}")
}

fn reply_text(request_mac: &str, status: u16, body: &[u8]) -> String {
    let body = hex(&Sha256::digest(body));
    format!("mm-res\n{request_mac}\n{status}\n{body}")
}

/// The `Authorization` value for a request, and its MAC (to check the reply with).
pub fn authorization(token: &str, method: &str, path: &str, body: &[u8]) -> (String, String) {
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let mut n = [0u8; 16];
    getrandom::fill(&mut n).expect("system RNG");
    let nonce = hex(&n);
    let mut m = keyed(token);
    m.update(request_text(method, path, ts_ms, &nonce, body).as_bytes());
    let mac = hex(&m.finalize().into_bytes());
    (format!("MM-HMAC {ts_ms}.{nonce}.{mac}"), mac)
}

/// Whether a reply's proof is mm-core's (constant time, through `verify_slice`).
pub fn proof_ok(token: &str, request_mac: &str, status: u16, body: &[u8], got: &str) -> bool {
    let Some(got) = unhex(got) else {
        return false;
    };
    let mut m = keyed(token);
    m.update(reply_text(request_mac, status, body).as_bytes());
    m.verify_slice(&got).is_ok()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vector as core/src/api/sign.rs.
    #[test]
    fn matches_mm_core() {
        let mut m = keyed("k");
        m.update(
            request_text("GET", "/api/v1/machines", 1_700_000_000_000, "00ff", b"").as_bytes(),
        );
        assert_eq!(
            hex(&m.finalize().into_bytes()),
            "2d12468c3eab509cba0e19e2d932b39cfee2acb5a8a88a936ebf072a8c9ffbb9"
        );
    }

    #[test]
    fn a_reply_counts_only_with_the_token() {
        let (_, mac) = authorization("t", "GET", "/", b"");
        let mut m = keyed("t");
        m.update(reply_text(&mac, 200, b"[]").as_bytes());
        let proof = hex(&m.finalize().into_bytes());
        assert!(proof_ok("t", &mac, 200, b"[]", &proof));
        assert!(!proof_ok("t", &mac, 200, b"[1]", &proof));
        assert!(!proof_ok("u", &mac, 200, b"[]", &proof));
        assert!(!proof_ok("t", &mac, 200, b"[]", "zz"));
    }
}

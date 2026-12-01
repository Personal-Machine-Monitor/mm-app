//! Signed requests (ADR 0017): the CLI and the desktop app never send the API token. Each request
//! carries an HMAC of itself made with the token, and mm-core signs its reply the same way. A
//! program that took the port while mm-core was down can't make either, so it learns nothing and
//! the clients don't believe what it says. The desktop app has its own copy of this
//! (app/src/sign.rs); the test vector below keeps the two in step.
//!
//! Request: `Authorization: MM-HMAC <ts_ms>.<nonce>.<mac>`, where `mac` is the hex HMAC-SHA256,
//! keyed with the token, of `mm-req\n<METHOD>\n<path and query>\n<ts_ms>\n<nonce>\n<sha256(body)>`.
//! Reply: `X-MM-Proof: <hex HMAC of mm-res\n<mac>\n<status>\n<sha256(body)>>`.

use ring::{digest, hmac};

pub const SCHEME: &str = "MM-HMAC ";
pub const PROOF: &str = "x-mm-proof";
/// How far a request's time may be from mm-core's clock; also how long a used one is remembered.
pub const WINDOW_MS: i64 = 60_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn body_hash(body: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, body).as_ref())
}

fn mac(token: &str, text: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    hex(hmac::sign(&key, text.as_bytes()).as_ref())
}

fn request_text(method: &str, path: &str, ts_ms: i64, nonce: &str, body: &[u8]) -> String {
    format!(
        "mm-req\n{method}\n{path}\n{ts_ms}\n{nonce}\n{}",
        body_hash(body)
    )
}

/// The `Authorization` value for a request, and its MAC (to check the reply's proof with).
pub fn authorization(token: &str, method: &str, path: &str, body: &[u8]) -> (String, String) {
    let ts_ms = crate::collect::now_ms();
    let nonce = super::random_hex(16);
    let m = mac(token, &request_text(method, path, ts_ms, &nonce, body));
    (format!("{SCHEME}{ts_ms}.{nonce}.{m}"), m)
}

/// A request's parts, from the `Authorization` value (after the scheme).
/// Marks a request that came signed with the token (the CLI, the desktop app), not from a
/// browser session: some things only those may do (`GET /api/v1/self/config`).
#[derive(Clone, Copy)]
pub struct SignedRequest;

pub struct Signed<'a> {
    pub ts_ms: i64,
    pub nonce: &'a str,
    pub mac: &'a str,
}

pub fn parse(value: &str) -> Option<Signed<'_>> {
    let mut parts = value.strip_prefix(SCHEME)?.split('.');
    let (ts, nonce, mac) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || nonce.is_empty() || nonce.len() > 64 || mac.len() != 64 {
        return None;
    }
    Some(Signed {
        ts_ms: ts.parse().ok()?,
        nonce,
        mac,
    })
}

/// Whether `s` is a request made with `token` (constant time). Freshness and reuse are the
/// caller's: see `Api::signed`.
pub fn verify(token: &str, s: &Signed, method: &str, path: &str, body: &[u8]) -> bool {
    let Some(want) = unhex(s.mac) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let text = request_text(method, path, s.ts_ms, s.nonce, body);
    hmac::verify(&key, text.as_bytes(), &want).is_ok()
}

/// The reply's proof for the request whose MAC is `request_mac`.
pub fn proof(token: &str, request_mac: &str, status: u16, body: &[u8]) -> String {
    mac(
        token,
        &format!("mm-res\n{request_mac}\n{status}\n{}", body_hash(body)),
    )
}

/// Whether a reply's `X-MM-Proof` is mm-core's (constant time).
pub fn proof_ok(token: &str, request_mac: &str, status: u16, body: &[u8], got: &str) -> bool {
    let Some(got) = unhex(got) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let text = format!("mm-res\n{request_mac}\n{status}\n{}", body_hash(body));
    hmac::verify(&key, text.as_bytes(), &got).is_ok()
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

    /// The same vector is in app/src/sign.rs: change both or neither.
    #[test]
    fn matches_the_desktop_apps_copy() {
        let text = request_text("GET", "/api/v1/machines", 1_700_000_000_000, "00ff", b"");
        assert_eq!(
            mac("k", &text),
            // printf 'mm-req\nGET\n/api/v1/machines\n1700000000000\n00ff\n<sha256 of "">' |
            //   openssl dgst -sha256 -hmac k
            "2d12468c3eab509cba0e19e2d932b39cfee2acb5a8a88a936ebf072a8c9ffbb9"
        );
    }

    #[test]
    fn requests_and_replies_check_out_only_with_the_token() {
        let (auth, m) = authorization("token", "PUT", "/api/v1/self/name", b"{\"name\":\"a\"}");
        let s = parse(&auth).unwrap();
        assert!(verify(
            "token",
            &s,
            "PUT",
            "/api/v1/self/name",
            b"{\"name\":\"a\"}"
        ));
        assert!(!verify(
            "other",
            &s,
            "PUT",
            "/api/v1/self/name",
            b"{\"name\":\"a\"}"
        ));
        assert!(!verify(
            "token",
            &s,
            "PUT",
            "/api/v1/self/name",
            b"{\"name\":\"b\"}"
        ));
        assert!(!verify(
            "token",
            &s,
            "PUT",
            "/api/v1/self/role",
            b"{\"name\":\"a\"}"
        ));
        assert!(!verify(
            "token",
            &s,
            "GET",
            "/api/v1/self/name",
            b"{\"name\":\"a\"}"
        ));
        let p = proof("token", &m, 200, b"ok");
        assert!(proof_ok("token", &m, 200, b"ok", &p));
        assert!(!proof_ok("token", &m, 200, b"forged", &p));
        assert!(!proof_ok("token", &m, 500, b"ok", &p));
        assert!(!proof_ok("other", &m, 200, b"ok", &p));
        assert!(parse("Bearer x").is_none() && parse("MM-HMAC 1.2").is_none());
    }
}

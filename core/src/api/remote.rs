//! Remote access (docs/architecture.md §8): the dashboard over HTTPS for machines with no
//! desktop, behind a password. Off until `mm-core set-password`. It serves a fixed subset of the
//! API: viewing, plus opening a pairing window. Settings change only on the machine itself.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::routes::{self, SessionRequest};
use super::{Api, ApiError, random_hex, static_files};

pub const PASSWORD_FILE: &str = "remote.password";
const CERT_FILE: &str = "remote-cert.der";
const KEY_FILE: &str = "remote-key.der";
/// The names and addresses the certificate covers, so a changed address remakes it.
const NAMES_FILE: &str = "remote-cert.names";
pub const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);
pub const MIN_PASSWORD: usize = 10;
/// More wrong passwords than this in a minute from one address, and its logins pause until the
/// minute is up.
const MAX_FAILURES: usize = 5;
/// From all addresses together: caps guessing spread over many addresses, while one guesser
/// alone can't lock the owner out.
const MAX_FAILURES_ALL: usize = 30;

/// Session ID → when it was made. Shared across in-process restarts, like local sessions.
pub type RemoteSessions = Arc<Mutex<HashMap<String, Instant>>>;

/// Recent failed logins, with where they came from.
#[derive(Default)]
pub struct Failures(Mutex<VecDeque<(Instant, IpAddr)>>);

impl Failures {
    /// Starts a login try, counted as a failure until it succeeds: logins sent all at once
    /// can't slip past the limit while their passwords are still being checked.
    fn begin(&self, from: IpAddr) -> bool {
        let mut f = self.0.lock().unwrap();
        while f
            .front()
            .is_some_and(|(t, _)| t.elapsed() > Duration::from_secs(60))
        {
            f.pop_front();
        }
        if f.len() >= MAX_FAILURES_ALL
            || f.iter().filter(|(_, ip)| *ip == from).count() >= MAX_FAILURES
        {
            return false;
        }
        f.push_back((Instant::now(), from));
        true
    }

    /// The try succeeded: it doesn't count. ponytail: removes that address's newest entry, not
    /// this try's own, which only matters to the timing of a pause already under way.
    fn succeeded(&self, from: IpAddr) {
        let mut f = self.0.lock().unwrap();
        if let Some(i) = f.iter().rposition(|(_, ip)| *ip == from) {
            f.remove(i);
        }
    }
}

/// One password check at a time: each argon2 check takes about 19 MB by design.
static CHECKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::encode_b64(random_hex(16).as_bytes())
        .map_err(|e| anyhow::anyhow!("salt: {e}"))?;
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("hashing: {e}"))?
        .to_string())
}

fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

pub fn read_password_hash(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(data_dir.join(PASSWORD_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The certificate browsers see, made on first use. ECDSA P-256, because browsers don't accept
/// Ed25519 server certificates (the node identity's kind). Self-signed: the browser warns once,
/// and the SHA-256 fingerprint `mm-core remote` prints lets you check it's this machine.
pub struct RemoteCert {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl RemoteCert {
    /// Covers this machine's addresses (people open `https://<address>:47472/`; no `.local`
    /// name service needed) plus its names. Remade when they change, at the next start.
    pub fn load_or_create(data_dir: &Path, hostname: &str, addresses: &[Ipv4Addr]) -> Result<Self> {
        let (cert_path, key_path) = (data_dir.join(CERT_FILE), data_dir.join(KEY_FILE));
        let names_path = data_dir.join(NAMES_FILE);
        let mut names: Vec<String> = addresses.iter().map(|ip| ip.to_string()).collect();
        names.extend([
            "127.0.0.1".into(),
            hostname.to_string(),
            format!("{hostname}.local"),
            "localhost".into(),
        ]);
        let listed = names.join("\n");
        if let (Ok(cert), Ok(key), Ok(had)) = (
            std::fs::read(&cert_path),
            std::fs::read(&key_path),
            std::fs::read_to_string(&names_path),
        ) && had == listed
        {
            return Ok(Self {
                cert: cert.into(),
                key,
            });
        }
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        // rcgen makes IP-address entries of the names that parse as addresses
        let mut params = rcgen::CertificateParams::new(names)?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, format!("mm-core on {hostname}"));
        let cert = params.self_signed(&key)?;
        crate::pairing::write_private(&key_path, &key.serialize_der())?;
        std::fs::write(&cert_path, cert.der())
            .with_context(|| format!("can't write {}", cert_path.display()))?;
        std::fs::write(&names_path, listed)?;
        tracing::info!("made a new remote-access certificate");
        Ok(Self {
            cert: cert.der().clone(),
            key: key.serialize_der(),
        })
    }

    /// `AB:CD:…`, as browsers show it in their certificate viewer.
    pub fn fingerprint(&self) -> String {
        ring::digest::digest(&ring::digest::SHA256, &self.cert)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    fn server_config(&self) -> Result<Arc<ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let mut config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![self.cert.clone()], key)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }
}

/// Binds now (a busy port is an immediate error), then serves until the future is dropped.
pub async fn bind(
    api: Arc<Api>,
    port: u16,
    cert: &RemoteCert,
) -> Result<impl Future<Output = ()> + use<>> {
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let tcp = TcpListener::bind(addr)
        .await
        .with_context(|| format!("can't listen on {addr}"))?;
    let acceptor = TlsAcceptor::from(cert.server_config()?);
    let (tx, rx) = mpsc::channel(16);
    tracing::info!(%addr, "remote access on (HTTPS)");
    let app = router(api);
    Ok(async move {
        // handshakes run on their own tasks, so one slow client can't hold up the others
        let accept = async move {
            loop {
                let Ok((stream, from)) = tcp.accept().await else {
                    // e.g. out of file handles: pause, or the loop spins at full CPU
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    if let Ok(Ok(tls)) =
                        tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await
                    {
                        let _ = tx.send((tls, from)).await;
                    }
                });
            }
        };
        let serve = axum::serve(
            Tls { rx, local: addr },
            app.into_make_service_with_connect_info::<Client>(),
        );
        tokio::select! {
            _ = accept => {}
            r = serve => if let Err(e) = r { tracing::error!("remote access stopped: {e}") },
        }
    })
}

struct Tls {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl axum::serve::Listener for Tls {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(conn) => conn,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.local)
    }
}

/// The address a request came from, for the login limits.
#[derive(Clone, Copy)]
struct Client(IpAddr);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, Tls>> for Client {
    fn connect_info(stream: axum::serve::IncomingStream<'_, Tls>) -> Self {
        Self(stream.remote_addr().ip())
    }
}

fn router(api: Arc<Api>) -> Router {
    Router::new()
        .route("/api/v1/session", post(session))
        .route("/api/v1/self", get(routes::get_self))
        .route("/api/v1/machines", get(routes::machines))
        .route("/api/v1/machines/{id}", get(routes::machine))
        .route(
            "/api/v1/machines/{id}/history",
            get(routes::machine_history),
        )
        .route("/api/v1/alerts", get(routes::get_alerts))
        .route("/api/v1/stream", get(routes::stream))
        .route("/api/v1/pairing", get(routes::pairing))
        .route("/api/v1/pairing/code", post(routes::pairing_code))
        .fallback(files)
        .layer(middleware::from_fn_with_state(api.clone(), guard))
        .with_state(api)
}

async fn files(uri: Uri) -> Response {
    static_files::files(&uri)
}

/// Same-origin requests only (CSRF), then a remote session for anything under /api.
async fn guard(State(api): State<Arc<Api>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Some(origin) = headers.get(header::ORIGIN)
        && origin.to_str().ok() != Some(&format!("https://{host}"))
    {
        return ApiError::new(StatusCode::FORBIDDEN, "cross-origin request refused")
            .into_response();
    }
    let path = req.uri().path();
    if !path.starts_with("/api/") || path == "/api/v1/session" || has_session(&api, headers) {
        next.run(req).await
    } else {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "log in with this machine's remote password",
        )
        .into_response()
    }
}

/// The page's session from its header or WebSocket subprotocol, as on the local API: a cookie
/// would also go to any other HTTPS port on this address.
fn has_session(api: &Api, headers: &HeaderMap) -> bool {
    let mut sessions = api.remote_sessions.lock().unwrap();
    sessions.retain(|_, made| made.elapsed() < SESSION_TTL);
    super::session_id(headers).is_some_and(|id| sessions.contains_key(id))
}

/// Trades the remote password for a session (24 hours).
async fn session(
    State(api): State<Arc<Api>>,
    ConnectInfo(Client(from)): ConnectInfo<Client>,
    Json(req): Json<SessionRequest>,
) -> Response {
    if !api.failures.begin(from) {
        return ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many wrong passwords: wait a minute",
        )
        .into_response();
    }
    let (Some(hash), Some(password)) = (api.remote_password.clone(), req.password) else {
        return ApiError::new(StatusCode::UNAUTHORIZED, "wrong password").into_response();
    };
    // argon2 takes tens of milliseconds by design: keep it off the async thread
    let Ok(_one_at_a_time) = CHECKING.acquire().await else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting down").into_response();
    };
    let ok = tokio::task::spawn_blocking(move || verify(&password, &hash))
        .await
        .unwrap_or(false);
    if ok {
        api.failures.succeeded(from);
    } else {
        tracing::warn!("remote login: wrong password");
        return ApiError::new(StatusCode::UNAUTHORIZED, "wrong password").into_response();
    }
    let id = random_hex(32);
    api.remote_sessions
        .lock()
        .unwrap()
        .insert(id.clone(), Instant::now());
    Json(routes::NewSession { session: id }).into_response()
}

/// This machine's LAN IPv4 addresses, for the URLs `mm-core remote` prints.
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    let Ok(networks) = sysinfo::Networks::new_with_refreshed_list() else {
        return vec![];
    };
    let mut found: Vec<Ipv4Addr> = networks
        .values()
        .flat_map(|n| n.ip_networks().iter().map(|ip| ip.addr))
        .filter_map(|ip| match ip {
            std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(v4),
            _ => None,
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_hash_and_verify() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2"));
        assert!(verify("correct horse battery", &hash));
        assert!(!verify("correct horse batterz", &hash));
        assert!(!verify("anything", "not a hash"));
    }

    #[test]
    fn the_certificate_follows_the_addresses() {
        let dir = std::env::temp_dir().join(format!("mm-remote-cert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = [Ipv4Addr::new(192, 168, 0, 22)];
        let first = RemoteCert::load_or_create(&dir, "box", &a).unwrap();
        let again = RemoteCert::load_or_create(&dir, "box", &a).unwrap();
        assert_eq!(
            first.fingerprint(),
            again.fingerprint(),
            "kept while nothing changed"
        );
        let moved =
            RemoteCert::load_or_create(&dir, "box", &[Ipv4Addr::new(192, 168, 0, 30)]).unwrap();
        assert_ne!(
            first.fingerprint(),
            moved.fingerprint(),
            "remade for a new address"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_pause_logins() {
        let f = Failures::default();
        let ip = |n| IpAddr::from([192, 168, 0, n]);
        assert!(f.begin(ip(1)));
        f.succeeded(ip(1)); // a right password doesn't count
        // tries in flight count, so a burst sent all at once gets MAX_FAILURES, not all of them
        let started = (0..20).filter(|_| f.begin(ip(1))).count();
        assert_eq!(started, MAX_FAILURES);
        // one guesser doesn't lock out the owner, on another address
        assert!(f.begin(ip(2)));
        // but guesses from many addresses are capped too
        let spread = (3..60).filter(|&n| f.begin(ip(n))).count();
        assert_eq!(spread, MAX_FAILURES_ALL - MAX_FAILURES - 1);
    }
}

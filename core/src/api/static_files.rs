//! The dashboard, built by `npm run build` in `ui/` and embedded in the binary (ADR 0011).
//! Release builds carry the files inside mm-core; debug builds read `ui/dist` from disk.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};

#[derive(rust_embed::Embed)]
#[folder = "../ui/dist"]
#[allow_missing = true] // tests and the core-only build run without a built UI
struct Ui;

/// No scripts or connections to anywhere but this origin; never framed (clickjacking).
const CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub async fn serve(State(api): State<Arc<super::Api>>, headers: HeaderMap, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return super::ApiError::not_found("no such endpoint").into_response();
    }
    if !api.dashboard_on() && !super::from_app(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Html("<!doctype html><title>Machine Monitor</title><p>The browser dashboard is turned off on this machine. Use the Machine Monitor app, or turn it back on with <code>mm-core dashboard on</code>."),
        )
            .into_response();
    }
    files(&uri)
}

/// The embedded files themselves (remote access serves these too, whatever `dashboard` says).
pub fn files(uri: &Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return super::ApiError::not_found("no such endpoint").into_response();
    }
    let path = if path.is_empty() { "index.html" } else { path };
    // in-app routes have no file extension: hand them the app
    let file = Ui::get(path).map(|f| (path, f)).or_else(|| {
        (!path.contains('.'))
            .then(|| Ui::get("index.html").map(|f| ("index.html", f)))
            .flatten()
    });
    match file {
        Some((name, f)) => {
            // hashed asset names never change content; index.html must always be fresh
            let cache = if name == "index.html" { "no-cache" } else { "public, max-age=31536000, immutable" };
            ([(header::CONTENT_TYPE, f.metadata.mimetype().to_string()), (header::CACHE_CONTROL, cache.into()), (header::CONTENT_SECURITY_POLICY, CSP.into())], f.data).into_response()
        }
        None if Ui::get("index.html").is_none() => Html(
            "<!doctype html><title>mm-core</title><p>The dashboard isn't built into this binary. Run <code>npm ci &amp;&amp; npm run build</code> in <code>ui/</code>, then rebuild mm-core.</p>",
        )
        .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

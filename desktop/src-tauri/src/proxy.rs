//! An HTTP proxy on this computer. What a browser, an app or a script sends
//! through it is written into the workspace's HTTP history.
//!
//! It reads HTTPS too, with a certificate authority made for this computer: only
//! programs told to trust it accept that. It listens on this computer only, unless
//! the person lets other devices in.

use crate::backend::Res;
use crate::history::{self, Exchange};
use futures_util::StreamExt;
use hudsucker::certificate_authority::RcgenAuthority;
use hudsucker::hyper::{header, Request, Response};
use hudsucker::rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use hudsucker::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use hudsucker::rustls::{self, crypto::ring, pki_types::*, DigitallySignedStruct, SignatureScheme};
use hudsucker::{Body, HttpContext, HttpHandler, Proxy, RequestOrResponse};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use strobes_core::config;

/// Not 8080, which Burp and others use.
const PORT: u16 = 8089;
/// Of each body, as it was sent; the history keeps less.
const KEPT: usize = 64 * 1024;

struct Running {
    status: Status,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The workspace it records for.
    workspace_id: String,
    /// Where to point programs at.
    address: String,
    /// Other devices on the network can use it.
    is_shared: bool,
}

pub fn status() -> Option<Status> {
    running().as_ref().map(|r| r.status.clone())
}

// ---- The certificate ----

fn certificate_file() -> PathBuf {
    config::config_dir().join("proxy").join("certificate.pem")
}

/// Made once for this computer; its key never leaves it.
fn authority() -> Res<(String, KeyPair)> {
    let (cert, key) = (certificate_file(), config::config_dir().join("proxy").join("key.pem"));
    if let (Ok(c), Ok(k)) = (std::fs::read_to_string(&cert), std::fs::read_to_string(&key)) {
        if let Ok(k) = KeyPair::from_pem(&k) {
            return Ok((c, k));
        }
    }
    let text = |e: hudsucker::rcgen::Error| e.to_string();
    let pair = KeyPair::generate().map_err(text)?;
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.distinguished_name.push(DnType::CommonName, "Strobes proxy on this computer");
    params.distinguished_name.push(DnType::OrganizationName, "Strobes");
    let day = time::OffsetDateTime::now_utc();
    params.not_before = day - time::Duration::days(1);
    params.not_after = day + time::Duration::days(825);
    let made = params.self_signed(&pair).map_err(text)?.pem();
    strobes_core::mcp::write_private(&key, &pair.serialize_pem()).map_err(|e| e.to_string())?;
    std::fs::write(&cert, &made).map_err(|e| e.to_string())?;
    Ok((made, pair))
}

/// A copy in Downloads, for a program or device that should trust it.
pub fn save_certificate() -> Res<String> {
    let (pem, _) = authority()?;
    let folder = dirs::download_dir().or_else(dirs::home_dir).ok_or("There is no Downloads folder.")?;
    let path = folder.join("strobes-proxy.crt");
    std::fs::write(&path, pem).map_err(|e| format!("It couldn't be saved: {e}"))?;
    Ok(path.display().to_string())
}

// ---- Recording ----

#[derive(Clone)]
struct Recorder {
    workspace_id: String,
    /// The request this copy is for: there is one copy for each.
    now: Option<(Exchange, Instant, Arc<Mutex<Vec<u8>>>)>,
}

fn pairs(headers: &hudsucker::hyper::HeaderMap) -> Vec<(String, String)> {
    headers.iter().map(|(n, v)| (n.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect()
}

/// Passes the body on as it comes and keeps its beginning. `done` when it is all
/// through, or given up.
fn listen(body: Body, kept: Arc<Mutex<Vec<u8>>>, done: impl FnOnce() + Send + Sync + 'static) -> Body {
    struct Last<F: FnOnce()>(Option<F>);
    impl<F: FnOnce()> Drop for Last<F> {
        fn drop(&mut self) {
            if let Some(f) = self.0.take() {
                f();
            }
        }
    }
    let last = Last(Some(done));
    Body::from_stream(body_stream(body).map(move |piece| {
        let _ = &last;
        if let Ok(bytes) = &piece {
            let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
            let room = KEPT.saturating_sub(kept.len());
            kept.extend(&bytes[..bytes.len().min(room)]);
        }
        piece
    }))
}

fn body_stream(body: Body) -> impl futures_util::Stream<Item = Result<hudsucker::hyper::body::Bytes, hudsucker::Error>> {
    http_body_util::BodyStream::new(body).filter_map(|f| async move { f.map(|f| f.into_data().ok()).transpose() })
}

/// The body as text, or what it is when it isn't text.
fn readable(bytes: &[u8], headers: &[(String, String)]) -> String {
    use std::io::Read;
    let is_gzip = headers.iter().any(|(n, v)| n == "content-encoding" && v.contains("gzip"));
    let mut out = Vec::new();
    if is_gzip {
        // As far as it was kept: the end may be missing.
        let mut from = flate2::read::MultiGzDecoder::new(bytes).take(KEPT as u64);
        let mut piece = [0u8; 4096];
        while let Ok(n @ 1..) = from.read(&mut piece) {
            out.extend(&piece[..n]);
        }
    } else {
        out.extend(bytes);
    }
    if out.contains(&0) {
        return format!("({} bytes that aren't text)", out.len());
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl HttpHandler for Recorder {
    async fn handle_request(&mut self, from: &HttpContext, mut req: Request<Body>) -> RequestOrResponse {
        if !from.client_addr.ip().is_loopback() && req.uri().host().is_some_and(is_own) {
            return Response::builder().status(403).body(Body::from("Strobes proxy: not for other devices.\n")).expect("a plain answer").into();
        }
        // Only what can be read back; those who don't ask for any stay without.
        if let Some(v) = req.headers_mut().get_mut(header::ACCEPT_ENCODING) {
            *v = header::HeaderValue::from_static("gzip");
        }
        if req.method() == hudsucker::hyper::Method::CONNECT {
            return req.into();
        }
        let kept = Arc::new(Mutex::new(Vec::new()));
        let e = Exchange { method: req.method().to_string(), url: req.uri().to_string(), from: "proxy".into(), request_headers: pairs(req.headers()), ..Default::default() };
        self.now = Some((e, Instant::now(), kept.clone()));
        let (parts, body) = req.into_parts();
        Request::from_parts(parts, listen(body, kept, || {})).into()
    }

    async fn handle_response(&mut self, _: &HttpContext, res: Response<Body>) -> Response<Body> {
        let Some((mut e, began, asked)) = self.now.take() else { return res };
        e.status = res.status().as_u16();
        e.ms = began.elapsed().as_millis() as u64;
        e.response_headers = pairs(res.headers());
        let kind = e.response_headers.iter().find(|(n, _)| n == "content-type").map_or("", |(_, v)| v.as_str());
        if history::is_noise(kind) {
            return res;
        }
        let kept = Arc::new(Mutex::new(Vec::new()));
        let (got, workspace_id) = (kept.clone(), self.workspace_id.clone());
        let done = move || {
            let take = |m: &Mutex<Vec<u8>>| std::mem::take(&mut *m.lock().unwrap_or_else(|e| e.into_inner()));
            e.request_body = readable(&take(&asked), &e.request_headers);
            e.response_body = readable(&take(&got), &e.response_headers);
            let _ = history::record(&workspace_id, &e);
        };
        let (parts, body) = res.into_parts();
        Response::from_parts(parts, listen(body, kept, done))
    }

    async fn handle_error(&mut self, _: &HttpContext, err: hudsucker::hyper_util::client::legacy::Error) -> Response<Body> {
        let why = std::error::Error::source(&err).map_or_else(|| err.to_string(), |s| s.to_string());
        if let Some((mut e, began, asked)) = self.now.take() {
            e.ms = began.elapsed().as_millis() as u64;
            e.request_body = readable(&asked.lock().unwrap_or_else(|e| e.into_inner()), &e.request_headers);
            e.response_body = format!("No answer: {why}");
            let _ = history::record(&self.workspace_id, &e);
        }
        Response::builder().status(502).header("content-type", "text/plain; charset=utf-8").body(Body::from(format!("Strobes proxy: no answer from the server.\n{why}\n"))).expect("a plain answer")
    }
}

// ---- To the server ----

/// Targets under test often have a certificate nobody vouches for; as in Burp,
/// that is for the tester to judge, not a reason to refuse.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// This computer's address on its network. Nothing is sent to find it.
fn network_address() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|a| !a.is_loopback() && !a.is_unspecified())
}

/// What runs on this computer for itself is not for other devices to reach.
fn is_own(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost") || host.to_lowercase().ends_with(".localhost") || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback() || a.is_unspecified())
}

pub async fn start(workspace_id: &str, is_shared: bool) -> Res<Status> {
    let workspace_id = crate::backend::uuid(workspace_id)?;
    stop();
    let text = |e: &dyn std::fmt::Display| format!("The proxy couldn't start: {e}");
    let (pem, key) = tokio::task::spawn_blocking(authority).await.map_err(|e| text(&e))??;
    let issuer = Issuer::from_ca_cert_pem(&pem, key).map_err(|e| text(&e))?;
    let provider = Arc::new(ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| text(&e))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    let connector = hyper_rustls::HttpsConnectorBuilder::new().with_tls_config(tls).https_or_http().enable_http1().build();
    let seen_as = if is_shared { network_address().ok_or("This computer isn't on a network that other devices could reach it on.")? } else { Ipv4Addr::LOCALHOST.into() };
    let from = if is_shared { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
    // The one before it may still hold the port for a moment.
    let mut listener = tokio::net::TcpListener::bind((from, PORT)).await;
    for _ in 0..5 {
        if listener.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        listener = tokio::net::TcpListener::bind((from, PORT)).await;
    }
    let listener = match listener {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind((from, 0)).await.map_err(|e| text(&e))?,
    };
    let port = listener.local_addr().map_err(|e| text(&e))?.port();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let proxy = Proxy::builder()
        .with_listener(listener)
        .with_ca(RcgenAuthority::new(issuer, 1000, ring::default_provider()))
        .with_http_connector(connector)
        .with_http_handler(Recorder { workspace_id: workspace_id.clone(), now: None })
        .with_graceful_shutdown(async move {
            let _ = rx.await;
        })
        .build()
        .map_err(|e| text(&e))?;
    tokio::spawn(async move {
        let _ = proxy.start().await;
    });
    let status = Status { workspace_id, address: format!("{seen_as}:{port}"), is_shared };
    *running() = Some(Running { status: status.clone(), stop: Some(tx) });
    Ok(status)
}

pub fn stop() {
    if let Some(tx) = running().take().and_then(|mut r| r.stop.take()) {
        let _ = tx.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_services() {
        assert!(["localhost", "LOCALHOST", "a.localhost", "127.0.0.1", "127.9.9.9", "0.0.0.0", "[::1]"].into_iter().all(is_own));
        assert!(!["example.com", "192.168.1.4", "localhost.example.com"].into_iter().any(is_own));
    }
}

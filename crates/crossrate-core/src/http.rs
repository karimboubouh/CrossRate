//! Shared HTTP client configuration for Binance P2P and FX requests.

use std::time::Duration;

pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

/// Build the client used by both the desktop app and the monitoring service.
///
/// Binance's public P2P endpoint answers browser-shaped requests; the origin and
/// accept headers mirror what the macOS client has always sent.
pub fn client() -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ORIGIN,
        reqwest::header::HeaderValue::from_static("https://p2p.binance.com"),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );

    let builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(USER_AGENT)
        .default_headers(headers);
    build_with_android_roots(builder)
        .build()
        .expect("could not build the HTTP client")
}

/// On Android, reqwest's `rustls` feature selects `rustls-platform-verifier`,
/// whose global verifier is only usable after JNI initialization. Supplying a
/// preconfigured client config with the web PKI roots avoids that panic and
/// keeps certificate verification on.
#[cfg(target_os = "android")]
fn build_with_android_roots(
    builder: reqwest::ClientBuilder,
) -> reqwest::ClientBuilder {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    builder.use_preconfigured_tls(tls)
}

#[cfg(not(target_os = "android"))]
fn build_with_android_roots(
    builder: reqwest::ClientBuilder,
) -> reqwest::ClientBuilder {
    builder
}

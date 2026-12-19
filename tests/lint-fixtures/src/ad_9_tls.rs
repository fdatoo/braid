// Model an ambient I/O exemption, including a call that is legitimate here.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
#![allow(deprecated)]

use std::sync::Arc;

pub fn ad_9_tls() {
    let _ = std::time::Instant::now();
    let _ = reqwest::Client::builder().danger_accept_invalid_certs(true); // methods
    let _ = reqwest::Client::builder().danger_accept_invalid_hostnames(true); // methods
    let _ = reqwest::Client::builder().tls_danger_accept_invalid_certs(true); // methods
    let _ = reqwest::Client::builder().tls_danger_accept_invalid_hostnames(true); // methods
    use reqwest::blocking::Client as Blocking;
    let _ = Blocking::builder().danger_accept_invalid_certs(true); // methods
    let _ = Blocking::builder().danger_accept_invalid_hostnames(true); // methods
    let _ = Blocking::builder().tls_danger_accept_invalid_certs(true); // methods
    let _ = Blocking::builder().tls_danger_accept_invalid_hostnames(true); // methods
}

pub fn ad_9_native_tls(builder: &mut native_tls::TlsConnectorBuilder) {
    builder.danger_accept_invalid_certs(true); // methods
    builder.danger_accept_invalid_hostnames(true); // methods
}

pub fn ad_9_rustls(
    mut config: rustls::client::danger::DangerousClientConfig<'_>,
    builder: rustls::client::danger::DangerousClientConfigBuilder,
    verifier: Arc<dyn rustls::client::danger::ServerCertVerifier>,
) {
    config.set_certificate_verifier(Arc::clone(&verifier)); // methods
    let _ = builder.with_custom_certificate_verifier(verifier); // methods
}

pub fn ad_9_openssl(
    builder: &mut openssl::ssl::SslConnectorBuilder,
    ssl: &mut openssl::ssl::SslRef,
    mut config: openssl::ssl::ConnectConfiguration,
) {
    use openssl::ssl::SslVerifyMode;

    builder.set_verify(SslVerifyMode::NONE); // methods
    builder.set_verify_callback(SslVerifyMode::PEER, |_, _| true); // methods
    ssl.set_verify(SslVerifyMode::NONE); // methods
    ssl.set_verify_callback(SslVerifyMode::PEER, |_, _| true); // methods
    config.set_verify_hostname(false); // methods
    let _ = config.verify_hostname(false); // methods
}

/// # Safety
/// Only type checked. The pointers would have to be valid if called.
pub unsafe fn ad_9_openssl_ffi(ctx: *mut openssl_sys::SSL_CTX, ssl: *mut openssl_sys::SSL) {
    unsafe {
        openssl_sys::SSL_CTX_set_verify(ctx, openssl_sys::SSL_VERIFY_NONE, None); // methods
        openssl_sys::SSL_set_verify(ssl, openssl_sys::SSL_VERIFY_NONE, None); // methods
    }
}

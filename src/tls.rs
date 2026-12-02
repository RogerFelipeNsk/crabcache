//! Native TLS acceptor using `rustls` with the `ring` crypto provider (zero OpenSSL, zero unsafe).

use crate::config::Config;
use rustls::RootCertStore;
use rustls::ServerConfig;
use rustls::server::WebPkiClientVerifier;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::path::Path;
use std::sync::Arc;
use tokio_rustls::TlsAcceptor;

/// Builds a `TlsAcceptor` from `config` when `tls_port > 0`, validating all PEM files upfront.
pub fn build_tls_acceptor(config: &Config) -> Result<Option<TlsAcceptor>, String> {
    if config.tls_port == 0 {
        return Ok(None);
    }
    let cert_path = config
        .tls_cert_file
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "TLS enabled (--tls-port > 0) but --tls-cert-file is missing".to_string())?;
    let key_path = config
        .tls_key_file
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "TLS enabled (--tls-port > 0) but --tls-key-file is missing".to_string())?;

    let certs = load_certs(Path::new(cert_path), "certificate")?;
    let key = load_key(Path::new(key_path))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol configuration failed: {e}"))?;

    let server_config =
        if let Some(ca_path) = config.tls_ca_cert_file.as_deref().filter(|s| !s.is_empty()) {
            let ca_certs = load_certs(Path::new(ca_path), "CA certificate")?;
            let mut roots = RootCertStore::empty();
            for cert in ca_certs {
                roots
                    .add(cert)
                    .map_err(|e| format!("invalid CA certificate in {ca_path}: {e}"))?;
            }
            let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .map_err(|e| format!("failed to build client certificate verifier: {e}"))?;
            builder
                .with_client_cert_verifier(verifier)
                .with_single_cert(certs, key)
                .map_err(|e| format!("invalid TLS certificate or key: {e}"))?
        } else {
            builder
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .map_err(|e| format!("invalid TLS certificate or key: {e}"))?
        };

    Ok(Some(TlsAcceptor::from(Arc::new(server_config))))
}

fn load_certs(path: &Path, kind: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let iter = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("failed to open TLS {kind} {}: {e}", path.display()))?;
    let mut certs = Vec::new();
    for item in iter {
        let cert = item.map_err(|e| format!("invalid PEM {kind} in {}: {e}", path.display()))?;
        certs.push(cert);
    }
    if certs.is_empty() {
        return Err(format!("no PEM {kind} entries found in {}", path.display()));
    }
    Ok(certs)
}

fn load_key(path: &Path) -> Result<PrivateKeyDer<'static>, String> {
    PrivateKeyDer::from_pem_file(path)
        .map_err(|e| format!("failed to load TLS private key {}: {e}", path.display()))
}

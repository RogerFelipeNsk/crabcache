//! Native TLS acceptor using `rustls` with the `ring` crypto provider (zero OpenSSL, zero unsafe).

use crate::config::Config;
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::path::Path;
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// The `ring` crypto provider, with the cipher suites, key exchange groups and signature algorithms it ships.
///
/// rustls 0.23.48 deprecated `ring::default_provider()` because *ring* has no post-quantum key exchange, and
/// offers no replacement for *ring*: the alternative, the `aws-lc-rs` provider, would add a C/CMake build and
/// negotiate `X25519MLKEM768`, which is a behavior change this project has not decided on. Until it does, the
/// deprecation is silenced here, in the only place the provider is built.
///
/// The order of `kx_groups` cannot bring back the X25519 preference of rustls 0.23.47: since 0.23.48 the server
/// picks, among the groups the client offers, the one with the lowest `NamedGroup::rank()`
/// (`rustls-0.23.49/src/server/hs.rs` ~L645-L665, `src/msgs/enums.rs` L266: P-384 is rank 1, X25519 and P-256 are
/// rank 2) and uses the provider's order only to break ties. Dropping P-384 from the list would stop clients that
/// offer only P-384 from connecting, so the default list is kept as it is.
#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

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
    let provider = ring_provider();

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

/// Builds a `TlsConnector` from `config` when `tls_replication` is enabled.
pub fn build_tls_connector(config: &Config) -> Result<Option<TlsConnector>, String> {
    if !config.tls_replication {
        return Ok(None);
    }
    build_tls_connector_from_files(
        config.tls_ca_cert_file.as_deref(),
        config.tls_cert_file.as_deref(),
        config.tls_key_file.as_deref(),
    )
    .map(Some)
}

/// Builds a `TlsConnector` from explicit CA and optional mTLS client cert/key paths.
pub fn build_tls_connector_from_files(
    ca_cert_file: Option<&str>,
    cert_file: Option<&str>,
    key_file: Option<&str>,
) -> Result<TlsConnector, String> {
    let ca_path = ca_cert_file.filter(|s| !s.is_empty()).ok_or_else(|| {
        "TLS replication enabled (--tls-replication) requires --tls-ca-cert-file".to_string()
    })?;
    let ca_certs = load_certs(Path::new(ca_path), "CA certificate")?;
    let mut roots = RootCertStore::empty();
    for cert in ca_certs {
        roots
            .add(cert)
            .map_err(|e| format!("invalid CA certificate in {ca_path}: {e}"))?;
    }

    let provider = ring_provider();
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS client protocol configuration failed: {e}"))?
        .with_root_certificates(roots);

    let client_config = match (
        cert_file.filter(|s| !s.is_empty()),
        key_file.filter(|s| !s.is_empty()),
    ) {
        (Some(c), Some(k)) => {
            let certs = load_certs(Path::new(c), "client certificate")?;
            let key = load_key(Path::new(k))?;
            builder
                .with_client_auth_cert(certs, key)
                .map_err(|e| format!("invalid TLS client certificate or key: {e}"))?
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "TLS client auth requires both --tls-cert-file and --tls-key-file".to_string(),
            );
        }
        (None, None) => builder.with_no_client_auth(),
    };

    Ok(TlsConnector::from(Arc::new(client_config)))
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

/// Safely extracts the first Subject Common Name (OID `2.5.4.3`) from a DER-encoded X.509 certificate.
pub fn extract_peer_cn(cert_der: &[u8]) -> Option<String> {
    const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
    let mut top = DerReader(cert_der);
    let (tag, cert_seq) = top.read_tlv()?;
    if tag != 0x30 {
        return None;
    }
    let mut cert = DerReader(cert_seq);
    let (tbs_tag, tbs_seq) = cert.read_tlv()?;
    if tbs_tag != 0x30 {
        return None;
    }
    let mut tbs = DerReader(tbs_seq);
    // Optional [0] EXPLICIT version
    if tbs.peek_tag() == Some(0xA0) {
        let _ = tbs.read_tlv()?;
    }
    // serialNumber (INTEGER), signature (SEQUENCE), issuer (SEQUENCE), validity (SEQUENCE)
    for expected in [0x02u8, 0x30, 0x30, 0x30] {
        let (t, _) = tbs.read_tlv()?;
        if t != expected {
            return None;
        }
    }
    // subject (Name = SEQUENCE of RDNs)
    let (subj_tag, subj_seq) = tbs.read_tlv()?;
    if subj_tag != 0x30 {
        return None;
    }
    let mut subj = DerReader(subj_seq);
    while !subj.is_empty() {
        let (rdn_tag, rdn_bytes) = subj.read_tlv()?;
        if rdn_tag != 0x31 {
            return None;
        }
        let mut rdn = DerReader(rdn_bytes);
        while !rdn.is_empty() {
            let (atv_tag, atv_bytes) = rdn.read_tlv()?;
            if atv_tag != 0x30 {
                return None;
            }
            let mut atv = DerReader(atv_bytes);
            let (oid_tag, oid) = atv.read_tlv()?;
            let (val_tag, val) = atv.read_tlv()?;
            if oid_tag == 0x06 && oid == OID_COMMON_NAME {
                // UTF8String (0x0C), PrintableString (0x13), TeletexString (0x14), IA5String (0x16)
                if matches!(val_tag, 0x0C | 0x13 | 0x14 | 0x16) {
                    let cn = std::str::from_utf8(val).ok()?;
                    if !cn.is_empty() && !cn.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
                        return Some(cn.to_string());
                    }
                }
            }
        }
    }
    None
}

struct DerReader<'a>(&'a [u8]);

impl<'a> DerReader<'a> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn peek_tag(&self) -> Option<u8> {
        self.0.first().copied()
    }

    fn read_tlv(&mut self) -> Option<(u8, &'a [u8])> {
        let &tag = self.0.first()?;
        // Reject indefinite/high-tag-number forms outside standard X.509 DN fields.
        if (tag & 0x1f) == 0x1f {
            return None;
        }
        let &len_byte = self.0.get(1)?;
        let (hdr_len, content_len) = if len_byte < 0x80 {
            (2usize, len_byte as usize)
        } else {
            let n = (len_byte & 0x7f) as usize;
            if n == 0 || n > 4 {
                return None;
            }
            let len_slice = self.0.get(2..2 + n)?;
            let mut v = 0usize;
            for &b in len_slice {
                v = (v << 8) | (b as usize);
            }
            (2 + n, v)
        };
        let end = hdr_len.checked_add(content_len)?;
        let content = self.0.get(hdr_len..end)?;
        self.0 = self.0.get(end..)?;
        Some((tag, content))
    }
}

#[cfg(test)]
mod tests {
    use super::extract_peer_cn;
    use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair};

    #[test]
    fn extract_peer_cn_reads_subject_cn_and_rejects_corrupt_der() {
        let mut params = CertificateParams::new(vec!["alice-mtls".into()]).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "alice-mtls");
        params.distinguished_name = dn;
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();

        assert_eq!(
            extract_peer_cn(cert.der().as_ref()),
            Some("alice-mtls".to_string())
        );
        assert_eq!(extract_peer_cn(&[]), None);
        assert_eq!(extract_peer_cn(&[0x30, 0x80, 0x00, 0x00]), None);
        assert_eq!(extract_peer_cn(&cert.der().as_ref()[..12]), None);
    }
}

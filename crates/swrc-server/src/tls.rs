//! The server's TLS identity: a self-signed certificate made on first start
//! and kept in the data folder. Games trust it by its SHA-256 fingerprint
//! (pinning), not by a certificate authority.

use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::path::Path;
use std::sync::Arc;

pub struct Identity {
    pub cert: Vec<u8>,
    key: Vec<u8>,
    pub fingerprint: String,
}

pub fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> anyhow::Result<Self> {
        let (cert_path, key_path) = (dir.join("server-cert.der"), dir.join("server-key.der"));
        let (cert, key) = match (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            (Ok(c), Ok(k)) => (c, k),
            _ => {
                let made = rcgen::generate_simple_self_signed(vec!["homeport".to_string()])?;
                let (c, k) = (made.cert.der().to_vec(), made.key_pair.serialize_der());
                std::fs::write(&cert_path, &c)?;
                std::fs::write(&key_path, &k)?;
                (c, k)
            }
        };
        let fingerprint = fingerprint(&cert);
        Ok(Identity { cert, key, fingerprint })
    }

    pub fn server_config(&self) -> anyhow::Result<Arc<ServerConfig>> {
        #[allow(deprecated)] // ring has no post-quantum key exchange; fine here
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
            )?;
        Ok(Arc::new(config))
    }
}

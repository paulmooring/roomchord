use std::{
    path::Path,
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result, ensure};
use rustls::{
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};

#[derive(Debug, Default)]
pub struct CertStore {
    live: RwLock<Option<Arc<CertifiedKey>>>,
    acme_challenge: RwLock<Option<Arc<CertifiedKey>>>,
    acme_domain: Option<String>,
}

impl CertStore {
    pub fn new(acme_domain: Option<String>) -> Self {
        Self {
            acme_domain,
            ..Self::default()
        }
    }

    pub fn set_live(&self, key: CertifiedKey) {
        *self.live.write().unwrap() = Some(Arc::new(key));
    }

    pub fn set_challenge(&self, key: Option<CertifiedKey>) {
        *self.acme_challenge.write().unwrap() = key.map(Arc::new);
    }

    pub fn load_pem(&self, cert: &[u8], key: &[u8]) -> Result<()> {
        self.set_live(Self::parse_pem(cert, key)?);
        Ok(())
    }

    #[allow(deprecated)] // Decision 028 uses the ring provider.
    pub fn parse_pem(cert: &[u8], key: &[u8]) -> Result<CertifiedKey> {
        let chain = rustls_pemfile::certs(&mut &cert[..]).collect::<std::io::Result<Vec<_>>>()?;
        ensure!(!chain.is_empty(), "empty certificate chain");
        let key = rustls_pemfile::private_key(&mut &key[..])?.context("missing private key")?;
        let certified =
            CertifiedKey::from_der(chain, key, &rustls::crypto::ring::default_provider())?;
        certified.keys_match()?;
        Ok(certified)
    }

    pub fn reload_pem(&self, cert_path: &Path, key_path: &Path) -> Result<()> {
        self.load_pem(&std::fs::read(cert_path)?, &std::fs::read(key_path)?)
    }
}

impl ResolvesServerCert for CertStore {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        // QUIC uses h3 ALPN; never return a challenge for a hello offering h3.
        if hello
            .alpn()
            .is_some_and(|mut values| values.any(|p| p == b"acme-tls/1"))
            && !hello
                .alpn()
                .is_some_and(|mut values| values.any(|p| p.starts_with(b"h3")))
        {
            return if self
                .acme_domain
                .as_deref()
                .is_some_and(|domain| hello.server_name() == Some(domain))
            {
                self.acme_challenge.read().unwrap().clone()
            } else {
                None
            };
        }
        self.live.read().unwrap().clone()
    }
}

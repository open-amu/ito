//! A proxied TLS handshake must never start an independent Windows URL retrieval.
//! Keep the patched verifier private so callers cannot supply their own trust roots.

#![cfg(windows)]

use rustls::{client::danger::ServerCertVerifier, crypto::CryptoProvider};
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/platform.rs"));

/// The local memory store or chain engine could not be created. Keep the
/// current site and retry after checking platform trust.
#[derive(Debug)]
pub struct TrustUnavailable;

impl std::fmt::Display for TrustUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("trust unavailable")
    }
}

impl std::error::Error for TrustUnavailable {}

fn trust_unavailable(_: rustls::Error) -> rustls::Error {
    rustls::Error::Other(rustls::OtherError(Arc::new(TrustUnavailable)))
}

/// Use Windows system trust, peer certificates, stapled OCSP and local caches.
/// Each verification owns a single synchronous chain engine until it returns.
/// If setup fails, abandon the attempt. Never retry with the online verifier.
///
/// ```
/// use ito_wintrust_sys::cache_only;
/// let _ = cache_only;
/// ```
/// ```compile_fail
/// use ito_wintrust_sys::verification::Verifier;
/// ```
pub fn cache_only(
    provider: Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, rustls::Error> {
    Ok(Arc::new(verification::Verifier::new(provider)?))
}

#[cfg(test)]
mod tests;

//! A proxied TLS handshake must never start an independent Windows URL retrieval.
//! Keep the patched verifier private so callers cannot supply their own trust roots.

#![cfg(windows)]

use rustls::{client::danger::ServerCertVerifier, crypto::CryptoProvider};
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/platform.rs"));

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

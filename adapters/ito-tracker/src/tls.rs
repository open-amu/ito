//! One TLS connection per request. The trust decision uses the original
//! hostname even when DNS was supplied by the host and the IP is pinned.

use crate::{Client, Result, TrackerError};
use rustls::{ClientConfig, ClientConnection, client::Resumption, pki_types::ServerName};
use rustls_platform_verifier::BuilderVerifierExt;
use std::{
    io::{Read, Write},
    sync::Arc,
};

#[cfg(test)]
mod tests;

impl Client {
    /// Enable HTTPS with platform trust policy. No user-provided verifier.
    #[cfg(not(target_os = "android"))]
    pub fn with_platform_tls(self) -> Result<Self> {
        self.enable_tls()
    }

    /// Initialize the verifier with the application's context and class loader.
    /// The host must package the matching platform verifier Android library.
    #[cfg(target_os = "android")]
    pub fn with_platform_tls(
        self,
        env: &mut jni::Env<'_>,
        context: jni::objects::JObject<'_>,
    ) -> Result<Self> {
        rustls_platform_verifier::android::init_with_env(env, context)
            .map_err(|_| TrackerError::TrustUnavailable)?;
        self.enable_tls()
    }

    /// Keep local operations and other protocols available when HTTPS cannot
    /// initialize. Only an authorized HTTPS attempt reports the missing trust.
    /// Android profiles have no application context for the platform verifier.
    pub fn with_profile_tls(mut self) -> Self {
        #[cfg(not(target_os = "android"))]
        {
            self.tls = Self::platform_config();
        }
        #[cfg(target_os = "android")]
        {
            self.tls = Err(TrackerError::TrustUnavailable);
        }
        #[cfg(windows)]
        self.proxy_tls.take();
        self
    }

    fn enable_tls(mut self) -> Result<Self> {
        self.tls = Ok(Self::platform_config()?);
        #[cfg(windows)]
        self.proxy_tls.take();
        Ok(self)
    }

    fn platform_config() -> Result<Arc<ClientConfig>> {
        let provider = provider();
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| TrackerError::TrustUnavailable)?
            .with_platform_verifier()
            .map_err(|_| TrackerError::TrustUnavailable)?
            .with_no_client_auth();
        config.resumption = Resumption::disabled();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }

    // The host may pin the proxy before or after enabling TLS. Select trust
    // only once announce has checked the request against the final profile.
    pub(super) fn https_config(&self) -> Result<Arc<ClientConfig>> {
        let config = self.tls.as_ref().map_err(|error| *error)?;
        #[cfg(windows)]
        if self.proxy.is_some() {
            return self.proxy_tls.get_or_init(|| proxy_config(config)).clone();
        }
        Ok(config.clone())
    }
}

#[cfg(windows)]
fn proxy_config(platform: &ClientConfig) -> Result<Arc<ClientConfig>> {
    // Reuse the TLS settings only. Each verification gets a fresh Windows
    // chain engine and a setup failure cannot select online trust.
    let verifier = ito_wintrust_sys::cache_only(platform.crypto_provider().clone())
        .map_err(|_| TrackerError::TrustUnavailable)?;
    let mut config = platform.clone();
    config.dangerous().set_certificate_verifier(verifier);
    Ok(Arc::new(config))
}

#[expect(
    deprecated,
    reason = "Pin ring across all hosts. No post-quantum capability is advertised."
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub(super) fn connect(
    config: Arc<ClientConfig>,
    host: &str,
    wire: &mut (impl Read + Write),
) -> Result<ClientConnection> {
    let name = ServerName::try_from(host.to_owned()).map_err(|_| TrackerError::Invalid)?;
    let mut conn = ClientConnection::new(config, name).map_err(|_| TrackerError::Unavailable)?;
    while conn.is_handshaking() {
        conn.complete_io(wire).map_err(|error| match error.kind() {
            std::io::ErrorKind::InvalidData => TrackerError::Forbidden,
            _ => crate::deadline::failure(error),
        })?;
    }
    Ok(conn)
}

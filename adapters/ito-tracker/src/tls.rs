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

/// Application-scoped Android trust. Only a context that initialized the
/// platform verifier can supply this configuration to a managed profile.
#[cfg(target_os = "android")]
#[derive(Clone)]
pub struct AndroidTrust(Arc<ClientConfig>);

#[cfg(target_os = "android")]
impl AndroidTrust {
    /// Pass the credential-protected application context on a Java thread.
    /// The platform verifier retains its class loader for the VM lifetime.
    pub fn new(env: &mut jni::Env<'_>, context: jni::objects::JObject<'_>) -> Result<Self> {
        rustls_platform_verifier::android::init_with_env(env, context)
            .map_err(|_| TrackerError::TrustUnavailable)?;
        Client::platform_config().map(Self)
    }
}

impl Client {
    /// Enable HTTPS with platform trust policy. No user-provided verifier.
    #[cfg(not(target_os = "android"))]
    pub fn with_platform_tls(self) -> Result<Self> {
        self.enable_tls()
    }

    /// Keep local operations and other protocols available when HTTPS cannot
    /// initialize. Only an authorized HTTPS attempt reports the missing trust.
    /// On Android require explicit trust for each profile, even when
    /// another caller has already initialized the verifier in this VM.
    pub fn with_profile_tls(
        mut self,
        #[cfg(target_os = "android")] trust: Option<AndroidTrust>,
    ) -> Self {
        #[cfg(not(target_os = "android"))]
        {
            self.tls = Self::platform_config();
        }
        #[cfg(target_os = "android")]
        {
            self.tls = trust
                .map(|trust| trust.0)
                .ok_or(TrackerError::TrustUnavailable);
        }
        #[cfg(windows)]
        self.proxy_tls.take();
        self
    }

    #[cfg(not(target_os = "android"))]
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
    let mut conn =
        ClientConnection::new(config, name).map_err(|_| TrackerError::RouteUnavailable)?;
    while conn.is_handshaking() {
        conn.complete_io(wire).map_err(handshake_failure)?;
    }
    Ok(conn)
}

fn handshake_failure(error: std::io::Error) -> TrackerError {
    if error.kind() != std::io::ErrorKind::InvalidData {
        return crate::deadline::failure(error);
    }
    // rustls wraps verifier failures in InvalidData. Only the typed setup
    // error distinguishes unavailable local trust from a rejected chain.
    #[cfg(windows)]
    use ito_wintrust_sys::TrustUnavailable;
    #[cfg(all(test, not(windows)))]
    use tests::TrustUnavailable;
    #[cfg(any(windows, test))]
    if let Some(rustls::Error::Other(cause)) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
        && cause.0.is::<TrustUnavailable>()
    {
        return TrackerError::TrustUnavailable;
    }
    TrackerError::Forbidden
}

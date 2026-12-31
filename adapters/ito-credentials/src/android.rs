//! The host supplies a Java object bound to its private no-backup directory.
//! JNI local references never escape a call, and no JVM exception or key
//! material is converted into a diagnostic.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use ito_ports::{sources::SourceError, store::ProfileId};
use ito_tracker::AndroidTrust;
use jni::{
    Env, JValue, JavaVM, jni_sig, jni_str,
    objects::{Global, JByteArray, JObject},
};
use std::sync::Arc;
use zeroize::Zeroizing;

const UNAVAILABLE: SourceError = SourceError::KeyUnavailable;

/// Two independent Android capabilities. Neither an activity reference
/// nor a JNI local reference survives construction. Keep the VM alive
/// through profile shutdown. A missing companion disables its own service.
#[derive(Clone)]
pub struct AndroidContext {
    keys: Option<Arc<AndroidKeyStore>>,
    trust: Option<AndroidTrust>,
}

impl AndroidContext {
    /// Call on an application JNI thread with the normal app context.
    /// Package the SourceKeyStore and platform verifier companions.
    pub fn new(env: &mut Env<'_>, context: &JObject<'_>) -> Result<Self, SourceError> {
        if context.is_null() || env.exception_check() {
            return Err(UNAVAILABLE);
        }
        let app = env
            .call_method(
                context,
                jni_str!("getApplicationContext"),
                jni_sig!("()Landroid/content/Context;"),
                &[],
            )
            .and_then(|result| result.l());
        if env.exception_check() {
            env.exception_clear();
            return Err(UNAVAILABLE);
        }
        let app = app.map_err(|_| UNAVAILABLE)?;
        if app.is_null() {
            return Err(UNAVAILABLE);
        }
        let keys = env
            .new_object(
                jni_str!("io/github/openamu/ito/SourceKeyStore"),
                jni_sig!("(Landroid/content/Context;)V"),
                &[JValue::Object(&app)],
            )
            .ok()
            .and_then(|provider| AndroidKeyStore::new(env, &provider).ok())
            .map(Arc::new);
        if env.exception_check() {
            env.exception_clear();
        }
        let trust = AndroidTrust::new(env, app).ok();
        if env.exception_check() {
            env.exception_clear();
        }
        Ok(Self { keys, trust })
    }

    /// Share the same provider across opens. No slot has been read.
    pub fn keys(&self) -> Option<Arc<AndroidKeyStore>> {
        self.keys.clone()
    }

    /// Use only this application's successfully initialized verifier.
    pub fn trust(&self) -> Option<AndroidTrust> {
        self.trust.clone()
    }
}

/// AndroidKeyStore-backed host provider. Keep the VM alive until this handle
/// and all outstanding calls are dropped. The Java companion must retain its
/// method signatures and app-private directory across app upgrades.
pub struct AndroidKeyStore {
    vm: JavaVM,
    provider: Global<JObject<'static>>,
}

impl AndroidKeyStore {
    /// Retain a host-created `io.github.openamu.ito.SourceKeyStore`. No local
    /// context or activity is required on subsequent worker threads.
    pub fn new(env: &Env<'_>, provider: &JObject<'_>) -> Result<Self, SourceError> {
        if provider.is_null() || env.exception_check() {
            return Err(UNAVAILABLE);
        }
        Ok(Self {
            vm: env.get_java_vm().map_err(|_| UNAVAILABLE)?,
            provider: env.new_global_ref(provider).map_err(|_| UNAVAILABLE)?,
        })
    }

    fn invoke<T>(
        &self,
        call: impl FnOnce(&mut Env<'_>) -> jni::errors::Result<Option<T>>,
    ) -> Result<T, SourceError> {
        self.vm
            .attach_current_thread(|env| -> jni::errors::Result<Option<T>> {
                if env.exception_check() {
                    return Ok(None);
                }
                let value = call(env);
                if env.exception_check() {
                    env.exception_clear();
                    return Ok(None);
                }
                value
            })
            .map_err(|_| UNAVAILABLE)?
            .ok_or(UNAVAILABLE)
    }
}

impl KeyStore for AndroidKeyStore {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.invoke(|env| {
            let name = env.new_string(format!("{SERVICE}/{}", account(profile, slot)))?;
            let result = env
                .call_method(
                    &self.provider,
                    jni_str!("load"),
                    jni_sig!("(Ljava/lang/String;)[B"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            if result.is_null() {
                return Ok(None);
            }
            let data = JByteArray::cast_local(env, result)?;
            if data.len(env)? != 32 {
                return Ok(None);
            }
            let bytes = Zeroizing::new(env.convert_byte_array(&data)?);
            data.set_region(env, 0, &[0; 32])?;
            Ok(bytes.as_slice().try_into().ok().map(SecretKey::new))
        })
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        self.invoke(|env| {
            let name = env.new_string(format!("{SERVICE}/{}", account(profile, slot)))?;
            let bytes = env.byte_array_from_slice(key.as_bytes())?;
            let result = env.call_method(
                &self.provider,
                jni_str!("insert"),
                jni_sig!("(Ljava/lang/String;[B)Z"),
                &[JValue::Object(&name), JValue::Object(&bytes)],
            );
            if !env.exception_check() {
                bytes.set_region(env, 0, &[0; 32])?;
            }
            Ok(result?.z()?.then_some(()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_android_context_leaves_both_system_capabilities_unavailable() {
        fn shareable<T: Send + Sync + Clone>() {}
        shareable::<AndroidContext>();
        let context: Option<AndroidContext> = None;
        assert!(context.as_ref().and_then(AndroidContext::keys).is_none());
        let client = ito_tracker::Client::new(std::time::Duration::from_secs(1))
            .expect("timeout")
            .with_profile_tls(context.as_ref().and_then(AndroidContext::trust));
        drop(client);
    }
}

//! The host supplies a Java object bound to its private no-backup directory.
//! JNI local references never escape a call, and no JVM exception or key
//! material is converted into a diagnostic.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use ito_ports::{sources::SourceError, store::ProfileId};
use jni::{
    Env, JValue, JavaVM, jni_sig, jni_str,
    objects::{Global, JByteArray, JObject},
};
use zeroize::Zeroizing;

const UNAVAILABLE: SourceError = SourceError::KeyUnavailable;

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

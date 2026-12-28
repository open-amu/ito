//! Compile a pinned copy of the Windows verifier without touching Cargo's registry.
//! A source update must be reviewed together with the exact cache-only changes.

use sha2::{Digest, Sha256};
use std::{env, fs, io, path::PathBuf};

const UPSTREAM: &str = "third_party/rustls-platform-verifier";
const MODULE: &str = "7bca5f8cc5b80164b52a8290d250f32e5c5e470459d137eec850555efe9a215e";
const WINDOWS: &str = "6b277079bdd38ddc7d13a813aaeeb0f290905c01e90639f6381d6c96d89f28a2";
const PATCHED: &str = "d8b4a0c9625d2955314954b2e1399c3d24a0c392154056dee1f7317f4fe77646";

fn check(source: &str, digest: &str) -> io::Result<()> {
    if format!("{:x}", Sha256::digest(source.as_bytes())) != digest {
        return Err(io::Error::other("unexpected platform verifier source"));
    }
    Ok(())
}

// A cached issuer may complete a chain. Windows handles revocation through a
// different retrieval path, so URL caching alone does not constrain OCSP or CRLs.
fn cache_only(source: &str) -> io::Result<String> {
    // The system engine lives for one verification. A previous end-certificate
    // cache entry must not mask a newly stapled revocation on the next handshake.
    let edits = [
        // CertVerifyCertificateChainPolicy takes an in/out status. Give it the
        // size and a null extra-output pointer even if SSL only sets dwError.
        (
            "let mut status: MaybeUninit<CERT_CHAIN_POLICY_STATUS> = MaybeUninit::uninit();",
            r#"let mut status = MaybeUninit::new(CERT_CHAIN_POLICY_STATUS {
            cbSize: mem::size_of::<CERT_CHAIN_POLICY_STATUS>() as u32,
            ..CERT_CHAIN_POLICY_STATUS::default()
        });"#,
        ),
        (
            "        config.hExclusiveRoot = exclusive_store.inner.as_ptr();",
            r#"        config.hExclusiveRoot = exclusive_store.inner.as_ptr();
        Self::cache_only(config)
    }

    fn cache_only(mut config: CERT_CHAIN_ENGINE_CONFIG) -> Result<Self, TlsError> {
        config.dwFlags = windows_sys::Win32::Security::Cryptography::CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL;"#,
        ),
        // Only failures creating the empty store and system chain engine
        // are local. Loading the peer's certificates can fail independently.
        (
            "        })?;\n\n        // Use the system's default root store and rules.",
            "        }).map_err(crate::trust_unavailable)?;\n\n        // Use the system's default root store and rules.",
        ),
        (
            "        let mut primary_cert = store.add_cert(primary_cert)?;",
            r#"        // Leave hExclusiveRoot null to retain the current user's system trust.
        if store.engine.is_none() {
            store.engine = Some(CertEngine::cache_only(CERT_CHAIN_ENGINE_CONFIG::zeroed_with_size())
                .map_err(crate::trust_unavailable)?);
        }
        let mut primary_cert = store.add_cert(primary_cert)?;"#,
        ),
        (
            "            | CERT_CHAIN_CACHE_END_CERT;",
            r#"            | CERT_CHAIN_CACHE_END_CERT
            | windows_sys::Win32::Security::Cryptography::CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL
            | windows_sys::Win32::Security::Cryptography::CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY
            | windows_sys::Win32::Security::Cryptography::CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE;"#,
        ),
    ];
    let mut patched = source.to_owned();
    for (anchor, replacement) in edits {
        if patched.matches(anchor).count() != 1 {
            return Err(io::Error::other(
                "expected one platform verifier patch site",
            ));
        }
        patched = patched.replace(anchor, replacement);
    }
    Ok(patched)
}

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={UPSTREAM}");
    let module = fs::read_to_string(format!("{UPSTREAM}/mod.rs"))?;
    let windows = fs::read_to_string(format!("{UPSTREAM}/windows.rs"))?;
    check(&module, MODULE)?;
    check(&windows, WINDOWS)?;
    let windows = cache_only(&windows)?;
    check(&windows, PATCHED)?;

    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?);
    fs::create_dir_all(out.join("verification"))?;
    fs::write(out.join("verification/mod.rs"), module)?;
    fs::write(out.join("verification/windows.rs"), windows)?;
    // Upstream targets Rust 2021, has optional diagnostic features and exposes
    // alternate roots. None of those entry points are exported by this crate.
    fs::write(
        out.join("platform.rs"),
        r#"#[allow(unsafe_code, unsafe_op_in_unsafe_fn, unexpected_cfgs, dead_code, unreachable_pub)]
#[path = "verification/mod.rs"]
mod verification;
"#,
    )
}

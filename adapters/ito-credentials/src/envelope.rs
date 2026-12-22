//! One versioned envelope per source. Only the vault may borrow the
//! decoded bytes, and it releases them before reading the next slot.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use ito_ports::sources::{MAX_CIPHERTEXT_BYTES, MAX_SOURCE_BYTES, SourceContext, SourceError};
use zeroize::Zeroizing;

use super::{KeyVersion, SecretKey};

const FORMAT: u8 = 1;
const REFERENCE: usize = size_of::<u64>();
const NONCE: usize = 24;
const TAG: usize = 16;
const HEADER: usize = 1 + REFERENCE + NONCE;
const OVERHEAD: usize = HEADER + TAG;
const _: () = assert!(MAX_SOURCE_BYTES + OVERHEAD <= MAX_CIPHERTEXT_BYTES);
const INVALID: SourceError = SourceError::ProtectionFailed;

fn associated(context: SourceContext, header: &[u8]) -> Vec<u8> {
    let mut bytes = b"ito.sources.envelope".to_vec();
    bytes.extend_from_slice(header);
    context.authenticate(|part| bytes.extend_from_slice(part));
    bytes
}

pub(super) fn seal(
    context: SourceContext,
    value: &str,
    version: KeyVersion,
    key: &SecretKey,
) -> Result<Vec<u8>, SourceError> {
    let mut nonce = [0; NONCE];
    getrandom::fill(&mut nonce).map_err(|_| INVALID)?;
    let mut bytes = Vec::with_capacity(
        value
            .len()
            .checked_add(OVERHEAD)
            .ok_or(SourceError::Limit)?,
    );
    bytes.push(FORMAT);
    bytes.extend_from_slice(&version.get().to_be_bytes());
    bytes.extend_from_slice(&nonce);
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: value.as_bytes(),
                aad: &associated(context, &bytes),
            },
        )
        .map_err(|_| INVALID)?;
    bytes.extend_from_slice(&ciphertext);
    Ok(bytes)
}

/// Reject invalid shapes before any provider lookup. The reference is
/// provisional until the entire header has been authenticated.
pub(super) fn version(bytes: &[u8]) -> Result<KeyVersion, SourceError> {
    if bytes.len() <= OVERHEAD || bytes.len() > MAX_SOURCE_BYTES + OVERHEAD || bytes[0] != FORMAT {
        return Err(INVALID);
    }
    let id = bytes[1..=REFERENCE].try_into().map_err(|_| INVALID)?;
    KeyVersion::new(u64::from_be_bytes(id)).ok_or(INVALID)
}

pub(super) fn open(
    context: SourceContext,
    bytes: &[u8],
    expected: KeyVersion,
    key: &SecretKey,
) -> Result<Zeroizing<Vec<u8>>, SourceError> {
    if version(bytes)? != expected {
        return Err(INVALID);
    }
    let (header, body) = bytes.split_at(HEADER);
    let nonce = &header[1 + REFERENCE..];
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: &associated(context, header),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| INVALID)
}

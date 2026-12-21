//! The driver names the interpretation of candidate bits. Storage preserves the
//! bounded ASCII spelling exactly, including case and punctuation.

use alloc::borrow::Cow;

/// An opaque identifier for the interpretation of candidate bits, independent
/// of the bridge ABI and library revision. Byte equality is intentional.
/// The allowed characters are ASCII letters, digits and `.-_+/`.
///
/// ```
/// use ito_ports::checkpoint::DriverFormat;
/// fn inspect(format: &DriverFormat) -> &str { format.as_str() }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::DriverFormat;
/// fn inspect(format: &DriverFormat) -> &str { format.as_str() }
/// fn forge() -> DriverFormat { DriverFormat("".into()) }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriverFormat(Cow<'static, str>);

impl DriverFormat {
    /// Maximum encoded size. Empty identifiers are invalid.
    pub const MAX_BYTES: usize = 64;

    /// Validate before copying an identifier from storage.
    pub fn new(value: &str) -> Option<Self> {
        valid(value).then(|| Self(Cow::Owned(value.into())))
    }

    /// Validate a driver constant without allocating at capture time.
    pub const fn from_static(value: &'static str) -> Option<Self> {
        if valid(value) {
            Some(Self(Cow::Borrowed(value)))
        } else {
            None
        }
    }

    /// Canonical bytes for persistent encoding and comparison.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

const fn valid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > DriverFormat::MAX_BYTES {
        return false;
    }
    let mut offset = 0;
    while offset < bytes.len() {
        let byte = bytes[offset];
        if !byte.is_ascii_alphanumeric() && !matches!(byte, b'.' | b'-' | b'_' | b'+' | b'/') {
            return false;
        }
        offset += 1;
    }
    true
}

#[cfg(test)]
mod tests;

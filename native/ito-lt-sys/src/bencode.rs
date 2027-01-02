//! Parse the host's metainfo and the final FFI envelope with one grammar.
//! Retain byte ranges, since decoding and re-encoding info can change its identity.

mod scan;
pub(crate) use scan::TOKENS;
#[cfg(test)]
mod tests;
mod token;

use core::{fmt, iter};
use token::Token;

/// A structural failure never contains source bytes or an endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BencodeError {
    /// Truncated, ambiguous or outside the native integer range.
    Invalid,
    /// Exceeded the byte, nesting or token budget. Retrying unchanged cannot help.
    Limit,
}

impl fmt::Display for BencodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid bencode",
            Self::Limit => "bencode limit exceeded",
        })
    }
}

impl std::error::Error for BencodeError {}

/// A fully validated borrowed value. Nothing is copied to the native library.
///
/// ```
/// use ito_lt_sys::Bencode;
/// assert_eq!(Bencode::parse(b"i3e").expect("integer").integer(), Some(3));
/// ```
/// ```compile_fail
/// use ito_lt_sys::Bencode;
/// assert_eq!(Bencode::parse(b"i3e").expect("integer").integer(), Some(3));
/// let _ = Bencode(b"i03e");
/// ```
#[derive(Clone, Copy)]
pub struct Bencode<'a>(&'a [u8]);

impl fmt::Debug for Bencode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Bencode([redacted])")
    }
}

impl<'a> Bencode<'a> {
    /// Check one complete value in at most 100 MiB, 99 nested containers
    /// and 10 million tokens. Binary keys must be unique within each dictionary.
    pub fn parse(input: &'a [u8]) -> Result<Self, BencodeError> {
        scan::validate(input)?;
        Ok(Self(input))
    }

    /// Original encoding, including length or container delimiters.
    pub const fn encoded(self) -> &'a [u8] {
        self.0
    }

    /// Raw string contents, without interpreting filenames or digest bytes as text.
    pub fn bytes(mut self) -> Option<&'a [u8]> {
        match Token::take(&mut self.0).ok()? {
            Token::Bytes(data) => Some(data),
            _ => None,
        }
    }

    /// Integers have a magnitude no larger than `i64::MAX`, as in the native reader.
    pub fn integer(mut self) -> Option<i64> {
        match Token::take(&mut self.0).ok()? {
            Token::Integer(value) => Some(value),
            _ => None,
        }
    }

    /// Iterate the immediate elements in their original order, without allocation.
    pub fn list(self) -> Option<impl Iterator<Item = Self> + 'a> {
        let mut input = self.0.strip_prefix(b"l")?.strip_suffix(b"e")?;
        Some(iter::from_fn(move || scan::next(&mut input).map(Self)))
    }

    /// Iterate the immediate key/value pairs without normalizing any key.
    pub fn dictionary(self) -> Option<impl Iterator<Item = (&'a [u8], Self)> + 'a> {
        let mut input = self.0.strip_prefix(b"d")?.strip_suffix(b"e")?;
        Some(iter::from_fn(move || {
            let Token::Bytes(key) = Token::take(&mut input).ok()? else {
                return None;
            };
            Some((key, Self(scan::next(&mut input)?)))
        }))
    }
}

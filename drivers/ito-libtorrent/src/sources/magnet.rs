//! Decode source parameters once. Never pass the original URI, display
//! names, bootstrap nodes or magnet options to the transfer session.

use ito_lt_sys::validate_topics;
use ito_ports::sources::{MAX_SOURCE_BYTES, SourceError, SourceKind, SourceList};

/// Bound the original URI including ignored extensions.
pub const MAX_MAGNET_BYTES: usize = 64 * 1024;
/// Include ignored fields and both supported topics.
pub const MAX_MAGNET_FIELDS: usize = 256;

/// One v1 or v2 exact topic, or both. No implicit public declaration.
///
/// ```
/// use ito_libtorrent::sources::Magnet;
/// assert!(Magnet::extract("magnet:?dn=missing").is_err());
/// ```
/// ```compile_fail
/// use ito_libtorrent::sources::Magnet;
/// assert!(Magnet::extract("magnet:?dn=missing").is_err());
/// let _ = Magnet(String::new());
/// ```
pub struct Magnet(String);

impl Magnet {
    /// Extract tr, ws and x.pe in field order. Assign consecutive fallback
    /// tiers to magnet trackers. Preserve literal plus signs in secrets.
    pub fn extract(input: &str) -> Result<(Self, SourceList), SourceError> {
        if input.len() > MAX_MAGNET_BYTES {
            return Err(SourceError::Limit);
        }
        if input.contains('#') || input.chars().any(char::is_control) {
            return Err(SourceError::Invalid);
        }
        let query = input.strip_prefix("magnet:?").ok_or(SourceError::Invalid)?;
        let mut sources = SourceList::new();
        let mut topics = String::from("magnet:?");
        let mut tier = 0u16;
        for (index, field) in query.split('&').enumerate() {
            if index >= MAX_MAGNET_FIELDS {
                return Err(SourceError::Limit);
            }
            let (name, raw) = field.split_once('=').ok_or(SourceError::Invalid)?;
            // A numbered suffix does not assign priority. Normalize the
            // parameter name only, never the endpoint or topic value.
            let name = name
                .rsplit_once('.')
                .filter(|(_, number)| {
                    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                })
                .map_or(name, |(base, _)| base);
            match name.to_ascii_lowercase().as_str() {
                "xt" => {
                    if topics.len() > "magnet:?".len() {
                        topics.push('&');
                    }
                    topics.push_str("xt=");
                    let exact = decode(raw)?;
                    if exact.contains('&') {
                        return Err(SourceError::Invalid);
                    }
                    topics.push_str(&exact);
                    if !validate_topics(&topics) {
                        return Err(SourceError::Invalid);
                    }
                }
                "tr" => {
                    sources.push(SourceKind::Tracker, tier, &decode(raw)?)?;
                    tier = tier.checked_add(1).ok_or(SourceError::Limit)?;
                }
                "ws" => sources.push(SourceKind::WebSeed, 0, &decode(raw)?)?,
                "x.pe" => sources.push(SourceKind::ExplicitPeer, 0, &decode(raw)?)?,
                "" => return Err(SourceError::Invalid),
                _ => {}
            }
        }
        if !validate_topics(&topics) {
            return Err(SourceError::Invalid);
        }
        Ok((Self(topics), sources))
    }

    /// Consume the exact topics for driver registration.
    pub fn into_topics(self) -> String {
        self.0
    }
}

fn decode(raw: &str) -> Result<String, SourceError> {
    let mut input = raw.bytes();
    let mut bytes = Vec::with_capacity(raw.len().min(MAX_SOURCE_BYTES));
    while let Some(byte) = input.next() {
        if bytes.len() == MAX_SOURCE_BYTES {
            return Err(SourceError::Limit);
        }
        bytes.push(if byte == b'%' {
            let high = digit(input.next())?;
            (high << 4) | digit(input.next())?
        } else {
            byte
        });
    }
    String::from_utf8(bytes).map_err(|_| SourceError::Invalid)
}

fn digit(byte: Option<u8>) -> Result<u8, SourceError> {
    let byte = byte.ok_or(SourceError::Invalid)?;
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(SourceError::Invalid),
    }
}

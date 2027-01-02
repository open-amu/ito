//! Decode source parameters once. Never pass the original URI, display
//! names, bootstrap nodes or magnet options to the transfer session.

mod topic;

use ito_lt_sys::validate_topics;
use ito_ports::sources::{MAX_SOURCE_BYTES, MAX_SOURCES, SourceError, SourceKind, SourceList};

/// Bound the original URI including ignored extensions.
pub const MAX_MAGNET_BYTES: usize = 64 * 1024;
/// Include ignored extensions, empty fields and both supported topics.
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
    /// tiers to usable trackers. Preserve literal plus signs in secrets.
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
        let mut endpoints = 0;
        let mut tier = 0u16;
        for (index, field) in query.split_terminator('&').enumerate() {
            if index >= MAX_MAGNET_FIELDS {
                return Err(SourceError::Limit);
            }
            // Empty fields are separators, not missing endpoint values.
            // Charge them before skipping so repeated '&' cannot evade the limit.
            if field.is_empty() {
                continue;
            }
            let (name, raw) = field.split_once('=').ok_or(SourceError::Invalid)?;
            // A numbered suffix does not assign priority. Endpoint values
            // retain their original case, including path credentials.
            let name = name
                .rsplit_once('.')
                .filter(|(_, number)| {
                    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                })
                .map_or(name, |(base, _)| base);
            // Magnets retain their separate field budget, including
            // rejected and duplicate input values.
            let name = name.to_ascii_lowercase();
            if matches!(name.as_str(), "tr" | "ws" | "x.pe") {
                endpoints += 1;
                if endpoints > MAX_SOURCES {
                    return Err(SourceError::Limit);
                }
            }
            match name.as_str() {
                "xt" => {
                    let bytes = decode(raw)?.ok_or(SourceError::Invalid)?;
                    let exact = String::from_utf8(bytes).map_err(|_| SourceError::Invalid)?;
                    topic::append(&mut topics, exact)?;
                }
                "tr" => {
                    if sources.consider(SourceKind::Tracker, tier, decode(raw)?.as_deref())? {
                        tier = tier.checked_add(1).ok_or(SourceError::Limit)?;
                    }
                }
                "ws" => {
                    sources.consider(SourceKind::WebSeed, 0, decode(raw)?.as_deref())?;
                }
                "x.pe" => {
                    sources.consider(SourceKind::ExplicitPeer, 0, decode(raw)?.as_deref())?;
                }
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

// Finish counting even after a bad escape. An invalid optional value still
// consumes its full input budget and cannot hide an oversized field.
fn decode(raw: &str) -> Result<Option<Vec<u8>>, SourceError> {
    let mut input = raw.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len().min(MAX_SOURCE_BYTES));
    let mut valid = true;
    while let Some((&byte, rest)) = input.split_first() {
        if bytes.len() == MAX_SOURCE_BYTES {
            return Err(SourceError::Limit);
        }
        input = rest;
        if byte == b'%' {
            if let [first, second, tail @ ..] = rest
                && let (Some(high), Some(low)) = (digit(*first), digit(*second))
            {
                input = tail;
                bytes.push((high << 4) | low);
                continue;
            }
            valid = false;
        }
        bytes.push(byte);
    }
    Ok(valid.then_some(bytes))
}

fn digit(byte: u8) -> Option<u8> {
    u8::try_from(char::from(byte).to_digit(16)?).ok()
}

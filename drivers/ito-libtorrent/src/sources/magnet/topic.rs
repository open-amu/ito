//! Only the host decodes base32 v1 topics. The native gate accepts the
//! same one-or-two exact hexadecimal topics as before.

use core::fmt::Write;
use ito_lt_sys::validate_topics;
use ito_ports::sources::SourceError;

pub(super) fn append(topics: &mut String, mut exact: String) -> Result<(), SourceError> {
    if exact.contains('&') {
        return Err(SourceError::Invalid);
    }
    // All supported URNs and digest alphabets are ASCII case-insensitive.
    // Fold only the decoded topic, leaving endpoint credentials untouched.
    exact.make_ascii_lowercase();
    if topics.len() > "magnet:?".len() {
        topics.push('&');
    }
    topics.push_str("xt=");
    if let Some(digest) = exact.strip_prefix("urn:btih:").filter(|v| v.len() == 32) {
        topics.push_str("urn:btih:");
        // Eight base32 digits encode exactly ten hex digits. Preserve all
        // leading zeros and reject padding and ambiguous numeric aliases.
        let (groups, _) = digest.as_bytes().as_chunks::<8>();
        for group in groups {
            let mut bits = 0_u64;
            for byte in group {
                let digit = match *byte {
                    value @ b'a'..=b'z' => value - b'a',
                    value @ b'2'..=b'7' => value - b'2' + 26,
                    _ => return Err(SourceError::Invalid),
                };
                bits = (bits << 5) | u64::from(digit);
            }
            write!(topics, "{bits:010x}").map_err(|_| SourceError::Invalid)?;
        }
    } else {
        topics.push_str(&exact);
    }
    if !validate_topics(topics) {
        return Err(SourceError::Invalid);
    }
    Ok(())
}

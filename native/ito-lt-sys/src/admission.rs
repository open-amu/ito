//! The native parser may see only exact content identifiers and the
//! original identity-bearing bytes. Source discovery stays with the host.

use crate::Bencode;

#[cfg(test)]
mod tests;

/// Check one hash-only magnet. At most one nonzero hexadecimal topic of
/// each supported kind is allowed. This neither parses sources nor connects.
pub fn validate_topics(magnet: &str) -> bool {
    let Some(fields) = magnet.strip_prefix("magnet:?") else {
        return false;
    };
    let (mut v1, mut v2) = (false, false);
    for field in fields.split('&') {
        let digest = if let Some(hash) = field.strip_prefix("xt=urn:btih:") {
            if v1 || hash.len() != 40 {
                return false;
            }
            v1 = true;
            hash
        } else if let Some(hash) = field.strip_prefix("xt=urn:btmh:1220") {
            if v2 || hash.len() != 64 {
                return false;
            }
            v2 = true;
            hash
        } else {
            return false;
        };
        if !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            || digest.bytes().all(|byte| byte == b'0')
        {
            return false;
        }
    }
    v1 || v2
}

/// Check that a host has removed every outer field except info and the
/// optional piece layers. Does not establish the validity of the layout
/// or of any digest. Only native admission can do that.
pub fn validate_metainfo(input: &[u8]) -> bool {
    check_envelope(input, None)
}

/// Require a public v1, hybrid or v2 info dictionary for managed tracker
/// registration. The pinned native parser verifies it again at attachment.
pub fn validate_tracker_metainfo(input: &[u8]) -> bool {
    check_envelope(input, Some(false))
}

/// Only explicitly private metadata may use a site-only grant.
pub fn validate_private_metainfo(input: &[u8]) -> bool {
    check_envelope(input, Some(true))
}

fn check_envelope(input: &[u8], privacy: Option<bool>) -> bool {
    let Some(mut root) = Bencode::parse(input).ok().and_then(Bencode::dictionary) else {
        return false;
    };
    let Some((b"info", info)) = root.next() else {
        return false;
    };
    let Some(mut fields) = info.dictionary() else {
        return false;
    };
    // Routing keys in info cannot be stripped without changing the identity.
    let (mut v1_layout, mut pieces) = (false, false);
    let (mut tree, mut v2) = (false, false);
    let mut private = false;
    if fields.any(|(name, value)| match name {
        b"private" => {
            private = value.integer() == Some(1);
            !matches!(value.integer(), Some(0 | 1))
        }
        b"length" | b"files" if privacy.is_some() => {
            if v1_layout {
                return true;
            }
            v1_layout = if name == b"length" {
                value.integer().is_some_and(|n| n >= 0)
            } else {
                value.list().is_some_and(|mut files| files.next().is_some())
            };
            !v1_layout
        }
        b"pieces" if privacy.is_some() => {
            pieces = value
                .bytes()
                .is_some_and(|hashes| !hashes.is_empty() && hashes.len().is_multiple_of(20));
            !pieces
        }
        b"file tree" if privacy.is_some() => {
            tree = value
                .dictionary()
                .is_some_and(|mut files| files.next().is_some());
            !tree
        }
        b"meta version" if privacy.is_some() => {
            let version = value.integer();
            v2 = version == Some(2);
            !matches!(version, Some(1 | 2))
        }
        b"announce" | b"announce-list" | b"nodes" | b"url-list" | b"httpseeds" | b"magnet-uri" => {
            true
        }
        _ => false,
    }) {
        return false;
    }
    // The pinned parser infers v1 from the file layout, even without
    // piece hashes. Each advertised format must supply both fields.
    if privacy.is_some_and(|required| {
        required != private || v1_layout != pieces || v2 != tree || !(pieces || v2)
    }) {
        return false;
    }
    match root.next() {
        None => true,
        Some((b"piece layers", layers)) if root.next().is_none() => {
            layers.dictionary().is_some_and(|mut entries| {
                entries.all(|(root, hashes)| {
                    root.len() == 32
                        && hashes
                            .bytes()
                            .is_some_and(|data| !data.is_empty() && data.len().is_multiple_of(32))
                })
            })
        }
        Some(_) => false,
    }
}

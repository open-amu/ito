//! Decode on scalar boundaries. Only the last visible extension and a
//! bounded prefix can survive shortening or numbering.

use super::encoding;
use encoding_rs::Encoding;
use ito_ports::files::{MAX_COMPONENT_BYTES, device_name};
use unicode_normalization::UnicodeNormalization;

fn printable(c: char) -> Option<char> {
    Some(match c {
        '/' => '／',
        '\\' => '＼',
        ':' => '：',
        '*' => '＊',
        '?' => '？',
        '"' => '＂',
        '<' => '＜',
        '>' => '＞',
        '|' => '｜',
        '\u{061c}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{206f}'
        | '\u{feff}' => return None,
        c if c.is_control() => return None,
        c => c,
    })
}

fn scan(raw: &[u8], encoding: &'static Encoding, mut emit: impl FnMut(usize, char)) -> Option<()> {
    let mut size = 0usize;
    encoding::read(raw, encoding, |text| {
        // These two canonical decompositions put a forbidden angle bracket
        // back into both comparison keys. Keep the stroke on a fullwidth sign.
        let expanded = text.chars().flat_map(|c| {
            let (base, stroke) = match c {
                '≮' => ('<', Some('\u{338}')),
                '≯' => ('>', Some('\u{338}')),
                c => (c, None),
            };
            std::iter::once(base).chain(stroke)
        });
        for c in expanded.filter_map(printable) {
            if size == 0 && matches!(c, '.' | ' ') {
                continue;
            }
            size = size.checked_add(c.len_utf8())?;
            emit(size, c);
        }
        Some(())
    })
}

pub(super) fn decode(raw: &[u8], encoding: &'static Encoding, number: usize) -> String {
    let mut head = String::new();
    let (mut dot, mut split, mut end) = (None, None, 0);
    let valid = scan(raw, encoding, |size, c| {
        if size <= MAX_COMPONENT_BYTES {
            head.push(c);
        }
        match c {
            '.' => dot = size.checked_sub(1),
            ' ' => {}
            _ => {
                split = dot;
                end = size;
            }
        }
    });
    if valid.is_none() {
        let mut fallback = format!("file-{number}");
        let mut parts = raw.rsplitn(2, |&b| b == b'.');
        if let Some(tail) = parts.next()
            && parts.next().is_some()
            && tail.len() < MAX_COMPONENT_BYTES
            && let Ok(text) = std::str::from_utf8(tail)
            && !text.is_empty()
            && text.chars().all(char::is_alphanumeric)
        {
            fallback.push('.');
            fallback.push_str(text);
        }
        return fallback;
    }
    if end <= MAX_COMPONENT_BYTES {
        head.truncate(end);
    } else if let Some(at) = split
        && end.saturating_sub(at) < MAX_COMPONENT_BYTES
    {
        // The extension may be far beyond the retained prefix.
        head.truncate(at);
        let _ = scan(raw, encoding, |size, c| {
            if size > at && size <= end {
                head.push(c);
            }
        });
    }
    head
}

pub(super) fn key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    name.nfd().flat_map(char::to_lowercase).nfd().collect()
}

pub(super) fn collision_key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    name.nfd()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfd()
        .collect()
}

fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    stem.eq_ignore_ascii_case("COM0") || stem.eq_ignore_ascii_case("LPT0") || device_name(name)
}

// For short stems a numbered sibling can be wider than the original leaf.
// Take that space from its ancestors before committing any directory name.
pub(super) fn leaf_width(name: &str, minimum: usize) -> Option<usize> {
    let plain = fit(name, "", MAX_COMPONENT_BYTES);
    let extension = plain.rfind('.').map_or(0, |at| plain[at..].len());
    let numbered = minimum.checked_add(extension)?.min(MAX_COMPONENT_BYTES);
    Some(plain.len().max(numbered))
}

pub(super) fn fit(name: &str, suffix: &str, limit: usize) -> String {
    let name = name.trim_end_matches(['.', ' ']);
    let room = limit.saturating_sub(suffix.len());
    let (stem, extension) = name
        .rfind('.')
        .map(|at| name.split_at(at))
        .filter(|(_, extension)| extension.len() < room)
        .unwrap_or((name, ""));
    let width = room.saturating_sub(extension.len());
    let mut stem = &stem[..stem.floor_char_boundary(width)];
    if extension.is_empty() {
        stem = stem.trim_end_matches(['.', ' ']);
    }
    if stem.is_empty() {
        stem = "_";
    }
    // Shortening may expose a device name. Also catch one introduced by
    // the conservative comparison used for new files.
    if reserved(stem)
        || (!stem.is_ascii() && (reserved(&key(stem)) || reserved(&collision_key(stem))))
    {
        let width = width.saturating_sub(1);
        let mut shortened = &stem[..stem.floor_char_boundary(width)];
        if extension.is_empty() {
            shortened = shortened.trim_end_matches(['.', ' ']);
        }
        format!("_{shortened}{suffix}{extension}")
    } else {
        format!("{stem}{suffix}{extension}")
    }
}

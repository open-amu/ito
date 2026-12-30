//! Detect once across the undecodable names. Repeated v2 ancestors are
//! slices of the same field, irrespective of the number of leaves below.

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{BIG5, DecoderResult, EUC_JP, Encoding, GBK, SHIFT_JIS, UTF_8};
use std::{collections::HashSet, ptr, str};

pub(super) fn select(
    label: Option<&[u8]>,
    title: &[u8],
    paths: &[Vec<&[u8]>],
) -> &'static Encoding {
    if let Some(encoding) = label.and_then(Encoding::for_label_no_replacement) {
        return encoding;
    }
    let mut detector = None;
    let mut feed = |raw: &[u8]| {
        if str::from_utf8(raw).is_ok() {
            return;
        }
        let sample =
            detector.get_or_insert_with(|| EncodingDetector::new(Iso2022JpDetection::Deny));
        sample.feed(raw, false);
        sample.feed(b"\n", false);
    };
    feed(title);
    let mut seen = HashSet::new();
    for depth in 0..paths.iter().map(Vec::len).max().unwrap_or_default() {
        seen.clear();
        for &raw in paths.iter().filter_map(|path| path.get(depth)) {
            if seen.insert(ptr::from_ref(raw)) {
                feed(raw);
            }
        }
    }
    let Some(mut detector) = detector else {
        return UTF_8;
    };
    detector.feed(&[], true);
    let guess = detector.guess(None, Utf8Detection::Deny);
    // A single-byte Western fallback can accept arbitrary corrupt bytes.
    if [GBK, BIG5, SHIFT_JIS, EUC_JP].contains(&guess) {
        guess
    } else {
        UTF_8
    }
}

// Never allocate a decoded copy of an entire metainfo-sized field.
pub(super) fn read(
    mut bytes: &[u8],
    encoding: &'static Encoding,
    mut visit: impl FnMut(&str) -> Option<()>,
) -> Option<()> {
    if let Ok(text) = str::from_utf8(bytes) {
        return visit(text);
    }
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut buffer = [0; 1024];
    loop {
        let (result, consumed, written) =
            decoder.decode_to_utf8_without_replacement(bytes, &mut buffer, true);
        visit(str::from_utf8(&buffer[..written]).ok()?)?;
        match result {
            DecoderResult::InputEmpty => return Some(()),
            DecoderResult::Malformed(..) => return None,
            DecoderResult::OutputFull => bytes = &bytes[consumed..],
        }
    }
}

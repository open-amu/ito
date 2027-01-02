//! Pin both sides of the decoder and layout limits using raw bencode, so
//! creating the fixtures cannot repair an out-of-order key or an odd length.

use super::*;
use std::fmt::Write;

const MIB: usize = 1024 * 1024;
const MAX_PIECE: usize = 32_767 * 16_384;

pub(super) fn compare(cases: &mut Comparison) {
    pieces(cases);
    files(cases);
    envelope(cases);
}

fn pieces(cases: &mut Comparison) {
    for width in [
        1,
        16_383,
        16_384,
        16_385,
        4 * MIB,
        4 * MIB + 1,
        8 * MIB,
        16 * MIB,
        32 * MIB,
        128 * MIB,
        MAX_PIECE,
    ] {
        let bytes = format!("d4:info{}e", INFO.replace("16384", &width.to_string()));
        cases.accepted(
            &format!("v1-{width}"),
            bytes.as_bytes(),
            &format!("1 0 {width} 1 1"),
            1,
        );
    }
    let excess = format!(
        "d4:info{}e",
        INFO.replace("16384", &(MAX_PIECE + 1).to_string())
    );
    refused("too wide", excess.as_bytes(), "rejected", Invalid);
    for hybrid in [false, true] {
        let (length, hashes, v1) = if hybrid {
            ("6:lengthi1e", "6:pieces20:01234567890123456789", 1)
        } else {
            ("", "", 0)
        };
        for width in [
            16_383,
            16_384,
            16_385,
            4 * MIB,
            8 * MIB,
            16 * MIB,
            32 * MIB,
            128 * MIB,
            256 * MIB,
        ] {
            let bytes = format!(
                "d4:infod9:file treed1:xd0:d6:lengthi1e11:pieces root32:0123456789abcdef0123456789abcdefeee\
                 {length}12:meta versioni2e4:name1:x12:piece lengthi{width}e{hashes}e12:piece layersdee"
            );
            let case = format!("{}-{width}", if hybrid { "hybrid" } else { "v2" });
            if width == 16_383 || width == 16_385 {
                refused(&case, bytes.as_bytes(), "rejected", Invalid);
            } else {
                // A v2 file is padded to one piece. Matching a hybrid to
                // the v1 single file removes that implicit tail padding.
                let slots = if hybrid { 1 } else { 2 };
                cases.accepted(
                    &case,
                    bytes.as_bytes(),
                    &format!("{v1} 1 {width} 1 {slots}"),
                    1,
                );
            }
        }
    }
    for count in [1_048_576_usize, 1_048_577, 2_097_152, 2_097_153] {
        let mut bytes = format!(
            "d4:infod6:lengthi{}e4:name1:x12:piece lengthi16384e6:pieces{}:",
            count * 16_384,
            count * 20
        )
        .into_bytes();
        bytes.resize(bytes.len() + count * 20, 0x1a);
        bytes.extend_from_slice(b"ee");
        if count > 2_097_152 {
            refused("too many pieces", &bytes, "rejected", Invalid);
        } else {
            cases.accepted(
                &format!("pieces-{count}"),
                &bytes,
                &format!("1 0 16384 {count} 1"),
                1,
            );
        }
    }
}

pub(super) fn members(count: usize, extra: &str) -> Vec<u8> {
    let mut data = "d4:infod5:filesl".to_owned();
    for i in 0..count {
        write!(data, "d6:lengthi1e4:pathl6:{i:06}ee").expect("file");
    }
    let hashes = "01234567890123456789".repeat(count.div_ceil(16384));
    write!(
        data,
        "{extra}e4:name1:x12:piece lengthi16384e6:pieces{}:{hashes}ee",
        hashes.len()
    )
    .expect("layout");
    data.into_bytes()
}

fn files(cases: &mut Comparison) {
    for count in [256, 257, 2_000, 8_192, 8_193, 100_000] {
        let bytes = members(count, "");
        cases.accepted(
            &format!("files-{count}"),
            &bytes,
            &format!("1 0 16384 {} {count}", count.div_ceil(16384)),
            count,
        );
    }
    let pad = "d4:attr1:p6:lengthi1e4:pathl1:pee";
    let link = "d4:attr1:l6:lengthi0e4:pathl1:le12:symlink pathl6:000000ee";
    let empty = "d4:attr1:p6:lengthi0e4:pathl1:pee";
    for (name, count, entry) in [
        ("pad", 1, pad),
        ("zero pad", 1, empty),
        ("link", 1, link),
        ("8192 with pad", 8191, pad),
        ("8193 with pad", 8192, pad),
    ] {
        cases.accepted(
            name,
            &members(count, entry),
            &format!("1 0 16384 1 {}", count + 1),
            count,
        );
    }
}

fn envelope(cases: &mut Comparison) {
    for size in [4 * MIB, 4 * MIB + 1, 100 * MIB, 100 * MIB + 1] {
        let mut input = format!("d4:info{INFO}1:z").into_bytes();
        let payload = size - input.len() - size.to_string().len() - 2;
        input.extend_from_slice(format!("{payload}:").as_bytes());
        input.resize(input.len() + payload, b'x');
        input.push(b'e');
        assert_eq!(input.len(), size);
        if size > 100 * MIB {
            refused("over 100 MiB", &input, "limit", Limit);
        } else {
            cases.accepted(&format!("bytes-{size}"), &input, SINGLE, 1);
        }
    }
    // Root, info key, ten info tokens, extension key, list and both ends.
    for tokens in [3_000_000, 3_000_001, 10_000_000, 10_000_001] {
        let mut input = format!("d4:info{INFO}1:zl").into_bytes();
        input.extend(b"0:".iter().copied().cycle().take((tokens - 16) * 2));
        input.extend_from_slice(b"ee");
        if tokens > 10_000_000 {
            refused("too many tokens", &input, "rejected", Limit);
        } else {
            cases.accepted(&format!("tokens-{tokens}"), &input, SINGLE, 1);
        }
    }
}

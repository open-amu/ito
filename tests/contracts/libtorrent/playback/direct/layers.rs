//! Two different full pieces force v2 verification to address an actual
//! piece layer. The hybrid also carries v1 hashes over the same extents.

use super::*;

fn metadata(format: formats::Format) -> Vec<u8> {
    // SHA-256 of the two 16 KiB leaf hashes for repeated A then repeated B.
    const ROOT: &[u8; 32] = b"\x76\xae\x75\x96\xe8\x21\x9b\x17\xab\x48\xa3\x31\xa0\x8b\xde\xbb\
                              \x3b\xcf\x83\xc6\x31\x2d\xc0\x42\x0f\xa5\xfe\xd5\x07\x1d\x2e\x82";
    const LAYER: &[u8; 64] = b"\x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
                               \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94\
                               \xdb\x03\x47\x4b\x1b\x90\x65\x7f\x9f\xe7\x42\xb4\xee\xd7\x75\xe8\
                               \xb9\x00\x01\x96\xbf\x26\x2d\x1b\xd8\x52\x1f\x8f\x7f\x3e\xdd\x3f";
    const V1: &[u8; 40] = b"\x7d\xb6\x7b\xac\xee\xec\xb3\xa4\x20\xbf\x37\xa7\xbe\xca\x4a\x45\x18\x5f\x8f\x3c\
                            \x79\x99\x6f\xbf\x59\x0a\xad\x9d\xa7\xce\x2f\xe0\x48\x08\x23\x33\x19\x13\xb6\xf0";
    let mut bytes = b"d4:infod9:file treed1:xd0:d6:lengthi32768e11:pieces root32:".to_vec();
    bytes.extend(ROOT);
    bytes.extend(b"eee");
    if matches!(format, formats::Format::Hybrid) {
        bytes.extend(b"6:lengthi32768e");
    }
    bytes.extend(b"12:meta versioni2e4:name1:x12:piece lengthi16384e");
    if matches!(format, formats::Format::Hybrid) {
        bytes.extend(b"6:pieces40:");
        bytes.extend(V1);
    }
    bytes.extend(b"e12:piece layersd32:");
    bytes.extend(ROOT);
    bytes.extend(b"64:");
    bytes.extend(LAYER);
    bytes.extend(b"ee");
    bytes
}

fn damaged_tail(format: formats::Format) {
    exercise(
        metadata(format),
        &[file(1)],
        [vec![b'A'; WIDTH], vec![b'B'; WIDTH]],
        Damage {
            member: Some(file(1)),
            byte: WIDTH * 2 - 1,
            piece: 1,
            reader: file(1),
            offset: (WIDTH - 1) as i64,
            expected: b"AB",
        },
    );
}

#[test]
fn a_hybrid_layer_with_a_damaged_final_byte_blocks_delivery_until_a_fresh_writer_repairs_it() {
    damaged_tail(formats::Format::Hybrid);
}

#[test]
fn a_v2_layer_with_a_damaged_final_byte_blocks_delivery_until_a_fresh_writer_repairs_it() {
    damaged_tail(formats::Format::V2);
}

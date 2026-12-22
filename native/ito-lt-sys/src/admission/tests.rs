//! Exercise the same two filters that guard raw pointers at the FFI boundary.

use super::{validate_metainfo, validate_topics};

#[test]
fn only_one_nonzero_hex_digest_per_kind_survives_the_magnet_gate() {
    let first = format!("xt=urn:btih:{}", "aB".repeat(20));
    let second = format!("xt=urn:btmh:1220{}", "De".repeat(32));
    for topics in [
        &first,
        &second,
        &format!("{first}&{second}"),
        &format!("{second}&{first}"),
    ] {
        let magnet = format!("magnet:?{topics}");
        assert!(validate_topics(&magnet));
        for suffix in [
            "&",
            "#",
            "\0",
            "&tr=http://tracker",
            "&ws=site",
            "&x.pe=1.2.3.4",
            "&dn=text",
            "&so=0",
            "&xt=",
            "%26tr=site",
            "&TR=site",
        ] {
            assert!(!validate_topics(&format!("{magnet}{suffix}")));
        }
    }
    for topics in [&first, &second] {
        let uri = format!("magnet:?{topics}");
        for bad in [
            uri[1..].to_owned(),
            uri[..uri.len() - 1].to_owned(),
            format!("{uri}0"),
            format!("{uri}&{topics}"),
            format!("{}g", &uri[..uri.len() - 1]),
            format!("magnet:?&{topics}"),
            uri.replace("xt=", "Xt="),
        ] {
            assert!(!validate_topics(&bad));
        }
    }
    for topic in [
        format!("xt=urn:btih:{}", "0".repeat(40)),
        format!("xt=urn:btmh:1220{}", "0".repeat(64)),
        second.replace("1220", "1320"),
        first.replace("btih", "btmh"),
        String::new(),
    ] {
        assert!(!validate_topics(&format!("magnet:?{topic}")));
    }
}

#[test]
fn outer_sources_cannot_be_disguised_as_approved_sections_or_dictionary_values() {
    let info = "4:infod4:name8:announce7:privatei1ee";
    assert!(validate_metainfo(format!("d{info}e").as_bytes()));
    assert!(validate_metainfo(
        format!("d{info}12:piece layersdee").as_bytes()
    ));
    for field in [
        "8:announce0:",
        "13:announce-listle",
        "7:comment0:",
        "9:httpseedsle",
        "4:infode",
    ] {
        assert!(!validate_metainfo(format!("d{field}{info}e").as_bytes()));
    }
    for field in [
        "10:magnet-uri0:",
        "5:nodesle",
        "8:url-listle",
        "1:z0:",
        "12:piece layersle",
        "12:piece layersd1:x0:e",
        "12:piece layersde12:piece layersde",
    ] {
        assert!(!validate_metainfo(format!("d{info}{field}e").as_bytes()));
    }
    for field in [
        "8:announce0:",
        "13:announce-listle",
        "9:httpseedsle",
        "8:url-listle",
        "5:nodesle",
        "10:magnet-uri0:",
        "7:privatei-1e",
        "7:privatei2e",
        "7:private1:0",
        "7:privatei1e7:privatei0e",
    ] {
        assert!(!validate_metainfo(format!("d4:infod{field}ee").as_bytes()));
    }
    for invalid in [
        "de",
        "d4:infolee",
        "d4:info0:e",
        "d12:piece layersdee",
        "ld4:infodeee",
    ] {
        assert!(!validate_metainfo(invalid.as_bytes()));
    }
}

#[test]
fn binary_piece_layers_allow_only_full_digests_and_cannot_inject_an_extra_key() {
    for (key, hashes, valid) in [
        (32, 32, true),
        (32, 64, true),
        (31, 32, false),
        (33, 32, false),
        (32, 0, false),
        (32, 31, false),
        (32, 33, false),
    ] {
        let mut meta = format!("d4:infod7:privatei0ee12:piece layersd{key}:").into_bytes();
        meta.extend(vec![255; key]);
        meta.extend(format!("{hashes}:").bytes());
        meta.extend(b"8:announce".iter().copied().cycle().take(hashes));
        meta.extend(b"ee");
        assert_eq!(validate_metainfo(&meta), valid);
    }
}

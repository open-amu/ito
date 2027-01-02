//! Exercise the same two filters that guard raw pointers at the FFI boundary.

use super::{
    validate_metainfo, validate_private_metainfo, validate_topics, validate_tracker_metainfo,
};

#[test]
fn tracker_registration_keeps_the_privacy_boundary_for_all_three_formats() {
    let tree = "9:file treed1:xd0:d6:lengthi3e11:pieces root32:0123456789abcdef0123456789abcdefeee";
    let version = "12:meta versioni2e";
    let pieces = "6:pieces20:abcdefghijklmnopqrst";
    let files = "5:filesld6:lengthi3e4:pathl1:xeee";
    let envelope = |layout: &str, hashes: &str, private: &str| {
        format!("d4:infod{layout}4:name1:x12:piece lengthi16384e{hashes}{private}ee")
    };
    for (layout, hashes) in [
        ("6:lengthi3e".to_owned(), pieces),
        ("6:lengthi3e12:meta versioni1e".to_owned(), pieces),
        (files.to_owned(), pieces),
        (format!("{tree}6:lengthi3e{version}"), pieces),
        (format!("{tree}{files}{version}"), pieces),
        (format!("{tree}{version}"), ""),
    ] {
        for (privacy, site) in [
            ("", false),
            ("7:privatei0e", false),
            ("7:privatei1e", true),
            ("7:privatei00e", true),
            ("7:private1:0", true),
            ("7:privatele", true),
            ("7:privatei-0e", true),
        ] {
            let input = envelope(&layout, hashes, privacy);
            assert_eq!(validate_tracker_metainfo(input.as_bytes()), !site);
            assert_eq!(validate_private_metainfo(input.as_bytes()), site);
        }
    }
    for (layout, hashes) in [
        (tree.to_owned(), ""),
        (version.to_owned(), ""),
        (format!("{tree}12:meta versioni1e"), ""),
        (format!("9:file treede{version}"), ""),
        (format!("9:file treele{version}"), ""),
        (format!("{tree}6:lengthi3e{version}"), ""),
        (format!("{tree}{files}{version}"), ""),
        (format!("{tree}{files}6:lengthi3e{version}"), pieces),
        (format!("{tree}5:filesle{version}"), ""),
        (format!("{tree}{version}"), pieces),
        (format!("{tree}{version}"), "6:pieces0:"),
        (format!("{tree}{version}"), "6:pieces1:a"),
        (format!("{tree}{version}"), "6:piecesle"),
    ] {
        for privacy in ["", "7:privatei1e"] {
            let input = envelope(&layout, hashes, privacy);
            assert!(!validate_tracker_metainfo(input.as_bytes()));
            assert!(!validate_private_metainfo(input.as_bytes()));
        }
    }
}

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
    ] {
        assert!(validate_metainfo(format!("d4:infod{field}ee").as_bytes()));
    }
    assert!(!validate_metainfo(b"d4:infod7:privatei1e7:privatei0eee"));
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

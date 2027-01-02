//! A permissive parser may not recover a route from the hashed dictionary
//! or turn a malformed private flag into public discovery.

use super::*;
use ito_ports::sources::SourceKind;

fn string(value: &str) -> String {
    format!("{}:{value}", value.len())
}

fn url(index: usize) -> String {
    format!("https://a.invalid/{index}")
}

pub(super) fn compare(cases: &mut Comparison) {
    let ordered = "6:lengthi1e4:name1:x";
    for (case, info) in [
        ("unsorted", INFO.replace(ordered, "4:name1:x6:lengthi1e")),
        ("leading zero", INFO.replace("i1e", "i01e")),
        ("duplicate", INFO.replace("4:name", "4:name1:y4:name")),
        (
            "inner tracker",
            INFO.replacen('d', &format!("d8:announce{}", string(&url(1))), 1),
        ),
        (
            "inner tiers",
            INFO.replacen('d', &format!("d13:announce-listll{}ee", string(&url(1))), 1),
        ),
    ] {
        let input = format!("d4:info{info}e");
        if cases.accepted(case, input.as_bytes(), SINGLE, 1).is_some() {
            let (metadata, list) = Metainfo::extract(input.as_bytes()).expect("inspect");
            assert_eq!(metadata.metainfo_bytes().bytes(), input.as_bytes());
            assert!(list.entries().is_empty());
            assert_eq!(list.discarded(), 0);
        }
    }
    for flag in ["i0e", "i1e", "i2e", "i-1e", "1:0", "i00e"] {
        let input = format!("d4:info{}7:private{flag}ee", &INFO[..INFO.len() - 1]);
        if cases
            .accepted(&format!("private-{flag}"), input.as_bytes(), SINGLE, 1)
            .is_some()
        {
            let (metadata, _) = Metainfo::extract(input.as_bytes()).expect("privacy");
            assert_eq!(metadata.is_private(), flag != "i0e");
        }
    }
    for count in [128, 129] {
        let entries: String = (0..count).map(|n| string(&url(n))).collect();
        let tiers: String = (0..count)
            .map(|n| format!("l{}e", string(&url(n))))
            .collect();
        for (case, raw, kind) in [
            (
                "trackers",
                format!("d13:announce-listll{entries}ee4:info{INFO}e"),
                SourceKind::Tracker,
            ),
            (
                "tiers",
                format!("d13:announce-listl{tiers}e4:info{INFO}e"),
                SourceKind::Tracker,
            ),
            (
                "seeds",
                format!("d4:info{INFO}8:url-listl{entries}ee"),
                SourceKind::WebSeed,
            ),
        ] {
            if cases
                .accepted(&format!("{case}-{count}"), raw.as_bytes(), SINGLE, 1)
                .is_some()
            {
                let (_, list) = Metainfo::extract(raw.as_bytes()).expect("sources");
                assert_eq!(list.discarded(), count - 128);
                assert_eq!(list.entries().len(), 128);
                for (index, source) in list.entries().iter().enumerate() {
                    assert_eq!(source.kind(), kind);
                    assert_eq!(
                        source.tier(),
                        if case == "tiers" { index as u16 } else { 0 }
                    );
                    assert!(source.value() == url(index));
                }
            }
        }
    }
    let url = url(1);
    for size in [4096, 4097] {
        let address = format!("{url}{}", "x".repeat(size - url.len()));
        let input = format!("d8:announce{}4:info{INFO}e", string(&address));
        if cases
            .accepted(&format!("address-{size}"), input.as_bytes(), SINGLE, 1)
            .is_some()
        {
            let (_, list) = Metainfo::extract(input.as_bytes()).expect("tracker");
            assert_eq!(list.discarded(), size - 4096);
            assert_eq!(list.entries().len(), 4097 - size);
            if size == 4096 {
                assert!(list.entries()[0].value() == address);
            }
        }
    }
    for (name, tiers) in [("wrong list", "i1e"), ("wrong tier", "li1ee")] {
        let input = format!(
            "d8:announce{}13:announce-list{tiers}4:info{INFO}e",
            string(&url)
        );
        if cases.accepted(name, input.as_bytes(), SINGLE, 1).is_some() {
            let (_, list) = Metainfo::extract(input.as_bytes()).expect("fallback");
            assert_eq!(list.entries().len(), 1);
            assert!(list.entries()[0].value() == url);
        }
    }
}

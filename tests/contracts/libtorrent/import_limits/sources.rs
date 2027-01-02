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
    mixed_sources(cases);
    let ordered = "6:lengthi1e4:name1:x";
    for (case, info) in [
        ("unsorted", INFO.replace(ordered, "4:name1:x6:lengthi1e")),
        ("leading zero", INFO.replace("i1e", "i01e")),
        (
            "leading zero in string length",
            INFO.replace("4:name1:x", "04:name01:x"),
        ),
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
    for flag in [
        "i0e", "i1e", "i2e", "i-1e", "1:0", "i00e", "i-0e", "le", "de",
    ] {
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

fn mixed_sources(cases: &mut Comparison) {
    let first = string(&url(0));
    let duplicates = format!("l{first}e").repeat(300);
    let trackers: String = (1..126).map(|n| string(&url(n))).collect();
    let seeds: String = (126..129).map(|n| string(&url(n))).collect();
    let oversized = string(&format!("{}{}", url(300), "x".repeat(4096)));
    let info = INFO.replacen(
        'd',
        &format!("d7:privatei00e8:announce{}", string(&url(301))),
        1,
    );
    let input = format!(
        "d8:announce{}13:announce-listli1el{oversized}e{duplicates}l{trackers}ee4:info{info}8:url-listl{seeds}ee",
        string(&url(302))
    );
    cases
        .accepted(
            "usable sources across malformed tiers and duplicates",
            input.as_bytes(),
            SINGLE,
            1,
        )
        .expect("tolerant parser");
    let (metadata, list) = Metainfo::extract(input.as_bytes()).expect("sources");
    assert!(metadata.is_private());
    assert_eq!(
        metadata.metainfo_bytes().bytes(),
        format!("d4:info{info}e").as_bytes()
    );
    assert_eq!(list.discarded(), 2);
    assert_eq!(list.entries().len(), 128);
    for (n, entry) in list.entries().iter().enumerate() {
        assert_eq!(
            entry.kind(),
            if n < 126 {
                SourceKind::Tracker
            } else {
                SourceKind::WebSeed
            }
        );
        assert_eq!(entry.tier(), u16::from((1..126).contains(&n)));
        assert!(entry.value() == url(n));
    }
}

//! Display decoding must preserve native payload numbering and must never
//! add a route to the registration or change the stored content proofs.

use super::*;

fn check_names(raw: &[u8], title: &str, multi_file: bool, expected: &[(u64, &str, u64)]) {
    let (info, _) = Metainfo::extract(raw).expect("verified layout");
    let (reloaded, _) = Metainfo::extract(info.metainfo_bytes().bytes()).expect("stored");
    for parsed in [info, reloaded] {
        let names = parsed.names().expect("payload names");
        assert_eq!(names.title(), title);
        assert_eq!(names.multi_file(), multi_file);
        let actual: Vec<_> = names
            .files()
            .iter()
            .map(|row| (row.file_id.get(), row.path.as_str(), row.bytes))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn single_files_use_the_title_and_a_one_file_list_keeps_its_folder() {
    let file = b"d8:encoding6:gb23124:infod6:lengthi3e4:name6:\xd6\xd0.mkv\
        12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    check_names(file, "中.mkv", false, &[(1, "中.mkv", 3)]);
    let folder = b"d4:infod5:filesld6:lengthi3e4:pathl1:yeee4:name1:x\
        12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    check_names(folder, "x", true, &[(1, "y", 3)]);
    let single_v2 = b"d4:infod9:file treed1:yd0:d6:lengthi3e11:pieces root32:\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaeee12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    check_names(single_v2, "x", false, &[(1, "x", 3)]);
    let nested_v2 = b"d4:infod9:file treed1:dd1:yd0:d6:lengthi3e11:pieces root32:\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaeeee12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    check_names(nested_v2, "x", true, &[(1, "d/y", 3)]);
}

#[test]
fn v1_keeps_empty_files_and_prefers_utf8_names_while_native_padding_has_no_name() {
    let raw = b"d8:encoding3:GBK4:infod5:filesld6:lengthi3e4:pathl1:zee\
        d4:attr1:p6:lengthi2ee\
        d6:lengthi0e4:pathl1:ae10:path.utf-8l3:dir5:x.txtee\
        d6:lengthi3e4:pathl20:_____padding_file_42ee\
        d6:lengthi3e4:pathl6:\xd6\xd0.mkveee\
        4:name3:old10:name.utf-84:show12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    check_names(
        raw,
        "show",
        true,
        &[(1, "z", 3), (3, "dir/x.txt", 0), (5, "中.mkv", 3)],
    );
    let invalid_aliases = b"d8:encoding3:GBK4:infod5:filesld6:lengthi3e4:pathl6:\xd6\xd0.mkve\
        10:path.utf-8l1:\xffeee4:name2:\xd6\xd010:name.utf-81:\xff\
        12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    check_names(invalid_aliases, "中", true, &[(1, "中.mkv", 3)]);
}

#[test]
fn display_names_cover_more_than_eight_thousand_slots() {
    const SLOTS: usize = 8192;
    let (info, _) = Metainfo::extract(&admission::metadata(SLOTS)).expect("former upper bound");
    let names = info.names().expect("all payload names");
    assert_eq!(names.files().len(), SLOTS);
    for (index, row) in names.files().iter().enumerate() {
        assert_eq!(row.file_id, file(index as u64 + 1));
        assert_eq!(row.path, index.to_string());
        assert_eq!(row.bytes, 1);
    }
    assert_eq!(
        Metainfo::extract(&admission::metadata(SLOTS + 1))
            .expect("longer layout")
            .0
            .names()
            .expect("all names")
            .files()
            .len(),
        SLOTS + 1
    );
}

#[test]
fn native_tree_slots_win_when_hybrid_empty_files_and_pads_are_in_a_different_order() {
    // libtorrent compares the nonempty payloads only. Its active layout comes
    // from the tree, including an empty file after the synthetic first pad.
    let tree = "d4:infod9:file treed1:ad0:d6:lengthi3e11:pieces root32:\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaee1:bd0:d6:lengthi0eee\
        1:dd1:cd0:d6:lengthi3e11:pieces root32:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbeeee";
    let v1 = "5:filesld6:lengthi3e4:pathl1:aeed6:lengthi0e4:pathl3:oldee\
        d4:attr1:p6:lengthi16381eed6:lengthi3e4:pathl1:d1:ceee";
    let hashes = "6:pieces40:1234567890123456789012345678901234567890";
    for (files, pieces, slots) in [("", "", 5), (v1, hashes, 4)] {
        let raw =
            format!("{tree}{files}12:meta versioni2e4:name1:x12:piece lengthi16384e{pieces}ee");
        let expected = [(1, "a", 3), (3, "b", 0), (4, "d/c", 3)];
        check_names(raw.as_bytes(), "x", true, &expected);
        let trial = Trial::new(raw.into_bytes(), 64);
        assert_eq!(trial.manifest.slot_count(), slots);
        assert_eq!(
            trial.manifest.entries()[1],
            LayoutEntry::Padding { bytes: 16381 }
        );
        for (slot, _, bytes) in expected {
            let span = trial.manifest.file(file(slot)).expect("native readback");
            assert_eq!(span.driver_index() as u64 + 1, slot);
            assert_eq!(span.length(), bytes);
        }
        trial.driver.close().expect("close");
    }
}

#[test]
fn an_old_encoding_survives_extraction_without_preserving_any_outer_address() {
    let clean = format!("d4:info{INFO}e");
    let (control, _) = Metainfo::extract(clean.as_bytes()).expect("unlabelled");
    for (label, retained) in [
        (string("gb2312"), "8:encoding3:GBK"),
        (string("UTF-8"), "8:encoding5:UTF-8"),
        (string(TRACKER), ""),
        (string("replacement"), ""),
        (format!("l{}e", string(TRACKER)), ""),
    ] {
        let raw = format!(
            "d8:announce{}7:comment{}8:encoding{label}4:info{INFO}e",
            string(TRACKER),
            string(SEED)
        );
        let (info, list) = Metainfo::extract(raw.as_bytes()).expect("label");
        assert_eq!(list.entries().len(), 1);
        assert_eq!(list.entries()[0].value(), TRACKER);
        let bytes = info.metainfo_bytes();
        assert_eq!(bytes.content_id(), control.metainfo_bytes().content_id());
        assert_eq!(
            bytes.bytes(),
            format!("d{retained}4:info{INFO}e").as_bytes()
        );
        let (again, routes) = Metainfo::extract(bytes.bytes()).expect("stored");
        assert!(routes.entries().is_empty());
        assert_eq!(again.metainfo_bytes(), bytes);
    }
}

#[test]
fn a_recorded_encoding_preserves_hybrid_proofs_without_admitting_arbitrary_labels() {
    use ito_libtorrent::sources::PieceHashes;
    use ito_ports::{playback::PieceVerifier, sources::MetainfoBytes, store::StoreFailure};

    let clean = formats::metadata(formats::Format::Hybrid);
    let (info, _) = Metainfo::extract(&clean).expect("native metadata");
    let manifest = info
        .layout(ManifestId::new(71).expect("manifest"))
        .expect("layout");
    let labelled = |label: &str| {
        let mut raw = format!("d8:encoding{}", string(label)).into_bytes();
        raw.extend_from_slice(&clean[1..]);
        MetainfoBytes::new(raw, info.metainfo_bytes().content_id()).expect("record")
    };
    let forged = labelled(TRACKER);
    assert_eq!(
        PieceHashes::from_metainfo(&forged, &manifest).err(),
        Some(StoreFailure::Corrupt)
    );
    let stored = labelled("GBK");
    let hashes = PieceHashes::from_metainfo(&stored, &manifest).expect("stored proofs");
    assert_eq!(hashes.verify(0, &formats::first_piece()), Ok(()));
    let trial = Trial::new(stored.bytes().to_vec(), 64);
    assert_eq!(trial.manifest, manifest);
    assert_eq!(trial.driver.content_id(), Some(stored.content_id()));
    let task = trial.snapshot();
    assert!(matches!(
        Libtorrent::<WriteHandle>::new(
            task.execution().session,
            trial.host.history,
            task.download(),
            manifest.manifest_id(),
            forged.bytes().to_vec(),
            64
        ),
        Err(DriverError::Invalid)
    ));
    trial.driver.close().expect("close");
}

#[test]
fn a_canonical_encoding_does_not_change_registration_privacy_or_allow_an_extra_field() {
    type Driver = Libtorrent<WriteHandle>;
    for private in [false, true] {
        let fields = INFO.strip_suffix('e').expect("open dictionary");
        let clean = format!(
            "d8:encoding3:GBK4:info{fields}7:privatei{}eee",
            u8::from(private)
        );
        let trial = Trial::registered(clean.into_bytes(), |host, task, bytes| {
            assert!(bytes.starts_with(b"d8:encoding3:GBK4:info"));
            let register = |route: bool, metadata: Vec<u8>| {
                let make = if route {
                    Driver::with_private_trackers
                } else {
                    Driver::with_trackers
                };
                make(
                    task.execution().session,
                    host.history,
                    task.download(),
                    ManifestId::new(71).expect("layout"),
                    metadata,
                    64,
                )
            };
            assert!(matches!(
                register(!private, bytes.to_vec()),
                Err(DriverError::Invalid)
            ));
            let mut extra = bytes[..bytes.len() - 1].to_vec();
            extra.extend(format!("8:url-list{}e", string(TRACKER)).bytes());
            assert!(matches!(
                register(private, extra),
                Err(DriverError::Invalid)
            ));
            wait(|| match register(private, bytes.to_vec()) {
                Err(DriverError::Pending) => None,
                result => Some(result.expect("privacy checked")),
            })
        });
        assert_eq!(trial.manifest.file(file(1)).expect("payload").length(), 3);
        trial.driver.close().expect("close");
    }
}

#[test]
fn managed_single_files_use_a_portable_title_after_native_layout_checks() {
    let long = format!("{}.mkv", "影".repeat(2000));
    let short = format!("{}.mkv", "影".repeat(83));
    for (name, expected) in [
        ("../film\\x\u{202e}.mkv", "／film＼x.mkv"),
        ("LPT1.mp4", "_LPT1.mp4"),
        ("\u{1}", "_"),
        (long.as_str(), short.as_str()),
    ] {
        let raw = format!(
            "d4:infod6:lengthi3e4:name{}12:piece lengthi16384e6:pieces20:12345678901234567890ee",
            string(name)
        );
        check_names(raw.as_bytes(), expected, false, &[(1, expected, 3)]);
        let torrent = ito_profile::Torrent::parse(raw.as_bytes()).expect("single payload");
        assert_eq!(torrent.title(), expected);
        assert_eq!(torrent.files().len(), 1);
        assert_eq!(torrent.files()[0].path, expected);
    }

    // The v2 tree supplies a real leaf even when the title alone is empty.
    for title in ["", ".."] {
        let raw = format!(
            "d4:infod9:file treed1:xd0:d6:lengthi3e11:pieces root32:\
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaeee12:meta versioni2e4:name{}12:piece lengthi16384eee",
            string(title)
        );
        check_names(raw.as_bytes(), "_", false, &[(1, "_", 3)]);
        let torrent = ito_profile::Torrent::parse(raw.as_bytes()).expect("single tree leaf");
        assert_eq!(torrent.title(), "_");
        assert_eq!(torrent.files()[0].path, "_");
    }
}

#[test]
fn managed_multi_file_paths_keep_every_slot_after_cleaning_traversal_and_collisions() {
    let mut raw = String::from("d4:infod5:filesl");
    let long = format!("{}.srt", "a".repeat(5000));
    let short = format!("dir/{}.srt", "a".repeat(251));
    let paths = [
        ("..", "CON.txt", "_/_CON.txt"),
        ("..", "con.TXT", "_/_con(1).TXT"),
        ("dir", "", "dir/_"),
        ("", "NUL", "_(1)/_NUL"),
        ("dir", "..", "dir/_(1)"),
        ("dir", "a/b\\c\u{2066}.srt", "dir/a／b＼c.srt"),
        ("dir", long.as_str(), short.as_str()),
    ];
    for (parent, leaf, _) in paths {
        raw.push_str(&format!(
            "d6:lengthi1e4:pathl{}{}ee",
            string(parent),
            string(leaf)
        ));
    }
    raw.push_str("e4:name2:..12:piece lengthi16384e6:pieces20:12345678901234567890ee");
    let (info, _) = Metainfo::extract(raw.as_bytes()).expect("native layout accepts all slots");
    assert!(info.names().expect("multi-file names").multi_file());
    let torrent = ito_profile::Torrent::parse(raw.as_bytes()).expect("portable names");
    assert_eq!(torrent.title(), "_");
    assert_eq!(torrent.files().len(), paths.len());
    for (index, (_, _, expected)) in paths.into_iter().enumerate() {
        let row = &torrent.files()[index];
        assert_eq!(row.file_id, file(index as u64 + 1));
        assert_eq!(row.bytes, 1);
        assert_eq!(row.path, expected);
        Target {
            kind: FileKind::Payload,
            path: format!("{}/{}", torrent.title(), row.path),
        }
        .check()
        .expect("within the title directory");
    }
}

#[test]
fn managed_parsing_refuses_a_nameable_v2_layout_missing_its_required_piece_layer() {
    let raw = b"d4:infod9:file treed1:xd0:d6:lengthi32768e11:pieces root32:\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaeee12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    let (info, _) = Metainfo::extract(raw).expect("valid identity and layout");
    assert!(!info.has_required_piece_layers());
    assert_eq!(info.names().expect("payload").files()[0].bytes, 32768);
    assert_eq!(
        ito_profile::Torrent::parse(raw).err(),
        Some(ito_profile::ProfileError::Source(SourceError::Invalid))
    );
}

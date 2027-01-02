//! Every returned spelling must survive the same three comparisons as a new
//! target, even when a name was shortened or a suffix itself already exists.

use super::canonical_encoding;
use ito_ports::files::{
    FileKind, MAX_COMPONENT_BYTES, MAX_DEPTH, MAX_PATH_BYTES, Target, check_keys,
};
use unicode_normalization::UnicodeNormalization;

fn clean(label: Option<&[u8]>, title: &[u8], paths: &[Vec<&[u8]>]) -> (String, Vec<String>) {
    super::clean(label, title, paths).expect("bounded input")
}

fn targets(title: &str, paths: &[String]) {
    let names = paths
        .iter()
        .map(|path| format!("{title}/{path}"))
        .collect::<Vec<_>>();
    let mut lower = Vec::new();
    let mut folded = Vec::new();
    for path in &names {
        Target {
            path: path.clone(),
            kind: FileKind::Payload,
        }
        .check()
        .expect("portable path");
        assert!(!path.split('/').any(|part| part.starts_with('.')));
        lower.push(path.nfd().flat_map(char::to_lowercase).nfd().collect());
        folded.push(
            path.nfd()
                .flat_map(char::to_uppercase)
                .flat_map(char::to_lowercase)
                .nfd()
                .collect(),
        );
    }
    check_keys(&names).expect("distinct paths");
    check_keys(&lower).expect("stored keys");
    check_keys(&folded).expect("admission keys");
}

fn tree(paths: &[&[&str]]) -> Vec<String> {
    let raw = paths
        .iter()
        .map(|path| path.iter().map(|part| part.as_bytes()).collect())
        .collect::<Vec<_>>();
    let (title, paths) = clean(None, b"Tree", &raw);
    assert_eq!(title, "Tree");
    assert_eq!(paths.len(), raw.len());
    targets(&title, &paths);
    paths
}

#[test]
fn utf8_wins_over_a_legacy_label_and_unreadable_stems_keep_their_extension() {
    assert_eq!(canonical_encoding(b" gb2312 "), Some("GBK"));
    assert_eq!(canonical_encoding(b"unknown"), None);
    assert_eq!(canonical_encoding(b"replacement"), None);
    let (title, paths) = clean(
        Some(b"GBK"),
        b"\xd6\xd0\xce\xc4",
        &[
            vec!["字幕".as_bytes(), b"\xd6\xd0\xce\xc4.srt"],
            vec![b"\xff.mkv"],
            vec![b"\xff"],
        ],
    );
    assert_eq!(title, "中文");
    assert_eq!(paths, ["字幕/中文.srt", "file-2.mkv", "file-3"]);
    assert_eq!(clean(Some(b"utf-8"), b"\xff.mp4", &[]).0, "file-1.mp4");
}

#[test]
fn common_legacy_names_without_an_encoding_use_the_torrent_sample() {
    for (encoding, name) in [
        (
            encoding_rs::SHIFT_JIS,
            "日本語の字幕と音声が入っている映画です",
        ),
        (encoding_rs::GBK, "这是一部有中文字幕的电影，第一集和第二集"),
    ] {
        let (bytes, _, failed) = encoding.encode(name);
        assert!(!failed);
        let (title, paths) = clean(None, &bytes, &[vec![&bytes, b"film.mkv"]]);
        assert_eq!(title, name);
        assert_eq!(paths, [format!("{name}/film.mkv")]);
    }
}

#[test]
fn path_separators_and_direction_controls_cannot_change_the_visible_extension() {
    let name = "./\\:*?\"<>|\0\u{061c}\u{200e}\u{200f}\u{202e}film\u{2067}.mp4\u{2069}. ";
    let (title, _) = clean(None, name.as_bytes(), &[]);
    assert_eq!(title, "／＼：＊？＂＜＞｜film.mp4");
    let names = tree(&[&["..", "", ".ito", ".ito-owner"], &["."], &["..."], &[""]]);
    assert_eq!(names, ["_/_/ito/ito-owner", "_(1)", "_(2)", "_(3)"]);
}

#[test]
fn every_device_name_is_protected_also_after_case_folding() {
    for device in [
        "con", "PRN ", "AuX", "Nul", "COM0", "cOm1", "COM9", "LpT0", "LPT¹", "COM²", "LPT³",
        "conin$", "CONOUT$", "conın$",
    ] {
        let name = format!("{device}.mkv");
        assert_eq!(tree(&[&[&name]]), [format!("_{name}")]);
    }
}

#[test]
fn the_same_directory_is_reused_but_a_file_cannot_be_its_ancestor() {
    let paths = tree(&[
        &["a"],
        &["A", "b.txt"],
        &["A", "b(1).txt"],
        &["A", "B.TXT"],
        &["A(1)"],
        &["A", "b.txt", "c"],
        &["A", "b.txt", "d"],
    ]);
    assert_eq!(
        paths,
        [
            "a",
            "A(1)/b.txt",
            "A(1)/b(1).txt",
            "A(1)/B(2).TXT",
            "A(1)(1)",
            "A(1)/b(3).txt/c",
            "A(1)/b(3).txt/d",
        ]
    );
}

#[test]
fn both_normalized_keys_preserve_distinct_names_and_the_order_of_collisions() {
    let paths = tree(&[
        &["Café.mkv"],
        &["Cafe\u{301}.mkv"],
        &["Straße.srt"],
        &["STRASSE.srt"],
        &["ß"],
        &["ẞ"],
        &["ss"],
        &["A*B"],
        &["A＊B"],
    ]);
    assert!(paths[1].ends_with("(1).mkv"));
    assert_eq!(paths[3], "STRASSE(1).srt");
    assert_eq!(paths[5], "ẞ(1)");
    assert_eq!(paths[6], "ss(2)");
    assert_eq!(paths[8], "A＊B(1)");
}

#[test]
fn decomposing_a_negated_inequality_cannot_reintroduce_a_reserved_character() {
    let names = tree(&[&["≮.txt"], &["<\u{338}.txt"], &["≯"], &[">\u{338}"]]);
    assert_eq!(
        names,
        [
            "＜\u{338}.txt",
            "＜\u{338}(1).txt",
            "＞\u{338}",
            "＞\u{338}(1)"
        ]
    );
}

#[test]
fn long_components_truncate_before_the_suffix_and_never_exceed_the_tree_budget() {
    let long = "😀".repeat(256);
    let leaf = format!("{long}.电影");
    let mut raw = vec![long.as_bytes(); MAX_DEPTH * 2];
    raw.push(leaf.as_bytes());
    let (title, paths) = clean(None, long.as_bytes(), &[raw.clone(), raw]);
    targets(&title, &paths);
    assert!(title.len() <= MAX_COMPONENT_BYTES);
    assert!(paths[0].ends_with(".电影"));
    assert!(paths[1].ends_with("(1).电影"));
    let many = vec!["d"; MAX_DEPTH * 2];
    let short = tree(&[&many]);
    assert!(short[0].split('/').count() < MAX_DEPTH);
    let dots = format!(
        "{} .{}",
        "a".repeat(MAX_COMPONENT_BYTES - 1),
        "x".repeat(MAX_PATH_BYTES)
    );
    tree(&[&[&dots]]);
    let cut = format!("NULx.{}", "s".repeat(MAX_COMPONENT_BYTES - 4));
    let path = tree(&[&[&cut]]);
    assert!(path[0].ends_with(&cut[4..]));
}

#[test]
fn repeated_slots_share_a_large_directory_and_do_not_exhaust_numbered_suffixes() {
    const COUNT: usize = 100_000;
    let directory = "長".repeat(100_000);
    let raw = vec![vec![directory.as_bytes(), b"x.mkv"]; COUNT];
    let (_, paths) = clean(None, b"title", &raw);
    assert_eq!(paths.len(), COUNT);
    assert!(paths.iter().all(|name| name.capacity() <= MAX_PATH_BYTES));
    assert!(
        paths
            .last()
            .expect("last")
            .ends_with(&format!("/x({}).mkv", COUNT - 1))
    );
    assert_eq!(
        super::clean(None, b"title", &vec![Vec::new(); 8193])
            .expect("empty names")
            .1
            .len(),
        8193
    );
}

#[test]
fn cutting_at_a_dot_or_before_an_unrepresentable_extension_still_gives_a_portable_name() {
    let overlong = "e".repeat(MAX_COMPONENT_BYTES);
    let stem = "a".repeat(MAX_COMPONENT_BYTES - 1);
    tree(&[
        &[&format!("{stem}.{overlong}")],
        &[&format!(
            "a.{} .{overlong}",
            "x".repeat(MAX_COMPONENT_BYTES - 3)
        )],
    ]);
}

#[test]
fn a_complete_path_exactly_at_the_byte_limit_keeps_the_original_spelling() {
    let dir = "d".repeat(MAX_COMPONENT_BYTES);
    let last = "e".repeat(240);
    let parts = [dir.as_str(), &dir, &dir, &last, "1234567890"];
    let original = parts.join("/");
    assert_eq!(original.len() + "Tree/".len(), MAX_PATH_BYTES);
    assert_eq!(tree(&[&parts]), [original]);
}

#[test]
fn a_duplicate_leaf_at_the_path_limit_keeps_the_suffix_and_extension_together() {
    let dir = "d".repeat(MAX_COMPONENT_BYTES);
    let last = "e".repeat(245);
    let parts = [dir.as_str(), &dir, &dir, &last, "x.mkv"];
    assert_eq!(parts.join("/").len() + "Tree/".len(), MAX_PATH_BYTES);
    let names = tree(&[&parts, &parts]);
    assert!(names[0].ends_with("/x.mkv"));
    assert!(names[1].ends_with("/x(1).mkv"));
}

#[test]
fn two_suffix_series_merge_only_when_the_extra_digit_truncates_the_last_distinction() {
    let common = "a".repeat(MAX_COMPONENT_BYTES - "(10).mkv".len());
    let first = format!("{common}bbbb.mkv");
    let second = format!("{common}cccc.mkv");
    let mut raw = vec![vec![first.as_bytes()]; 11];
    raw.extend(vec![vec![second.as_bytes()]; 11]);
    let (title, names) = clean(None, b"Tree", &raw);
    targets(&title, &names);
    assert_eq!(names[9], format!("{common}b(9).mkv"));
    assert_eq!(names[10], format!("{common}(10).mkv"));
    assert_eq!(names[20], format!("{common}c(9).mkv"));
    assert_eq!(names[21], format!("{common}(11).mkv"));
}

#[test]
fn a_legacy_component_crossing_decoder_buffers_preserves_its_tail_or_refuses_the_whole_stem() {
    let prefix = "字幕".repeat(1200);
    let (bytes, _, failed) = encoding_rs::SHIFT_JIS.encode(&prefix);
    assert!(!failed);
    let mut raw = bytes.into_owned();
    raw.extend_from_slice(b".srt");
    let (title, _) = clean(Some(b"Shift_JIS"), &raw, &[]);
    assert_eq!(title, format!("{}字.srt", "字幕".repeat(41)));
    raw.truncate(raw.len() - 4);
    raw.extend_from_slice(b"\xff.srt");
    assert_eq!(clean(Some(b"Shift_JIS"), &raw, &[]).0, "file-1.srt");
}

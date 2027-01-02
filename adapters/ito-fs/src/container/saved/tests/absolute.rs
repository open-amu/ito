//! A relative open can work while the absolute path advertised to an external
//! player still exceeds the operating system's path argument limit.

use super::*;

const SYSTEM: usize = if cfg!(target_vendor = "apple") {
    1024
} else {
    4096
};

// Include the root, separator and NUL. Leave the requested space for
// a public name, even on systems with a long temporary directory.
fn limited(bytes: usize) -> (Scratch, PathBuf, Manifest, Root) {
    let nonce = getrandom::u64().expect("temporary name");
    let path = std::env::temp_dir().join(format!("ito-length-{nonce:016x}"));
    crate::create_private_directory(&path).expect("private test directory");
    let scratch = Scratch(path.canonicalize().expect("system prefix"));
    let mut prefix = scratch.0.clone();
    let mut remaining = SYSTEM - bytes - 2 - prefix.as_os_str().len();
    while remaining > 220 {
        prefix.push("p".repeat(199));
        fs::create_dir(&prefix).expect("parent");
        remaining -= 200;
    }
    prefix.push("r".repeat(remaining - 1));
    let raw = format!("{}////./", prefix.display());
    let root = Root::register_downloads(raw.as_ref(), ProfileId::new(1).expect("profile"))
        .expect("dedicated root");
    let base = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("private group");
    (scratch, prefix, base, root)
}

#[test]
fn an_external_player_can_open_a_maximum_relative_name_after_allocation() {
    let (scratch, base, root) = output();
    let source = format!(
        "{}/{}/{}/extra/{}",
        "x".repeat(255),
        "y".repeat(255),
        "z".repeat(255),
        "長".repeat(82) + ".mkv"
    );
    assert_eq!(source.len(), 1024);
    let files = reserve(&root, &base, None, &[(1, &source)]).expect("admit");
    drop(root.pin_payloads(&base, &files).expect("relative pin"));
    let locations = root.locate(&base, &files).expect("verified location");
    let path = scratch.0.join(locations[0].as_ref().expect("visible file"));
    assert_eq!(fs::read(&path).expect("external read"), b"");
    assert!(path.as_os_str().len() < SYSTEM);
    assert!(path.to_str().expect("name").ends_with(".mkv"));
}

#[test]
fn an_exact_utf8_leaf_and_a_collision_fit_with_the_root_separator_and_nul() {
    let (_scratch, prefix, base, root) = limited(31);
    let source = "長".repeat(10) + ".mkv";
    let first = reserve(&root, &base, None, &[(1, &source)]).expect("first");
    let second = reserve(&root, &base, None, &[(2, &source)]).expect("collision");
    for (file, name) in [
        (&first, "長".repeat(9) + ".mkv"),
        (&second, "長".repeat(8) + "(1).mkv"),
    ] {
        assert_eq!(paths(file), [name.as_str()]);
        let absolute = prefix.join(&name);
        assert_eq!(absolute.as_os_str().len(), SYSTEM - 1);
        assert_eq!(fs::read(&absolute).expect("external read"), b"");
        assert_eq!(root.locate(&base, file).expect("listed"), [Some(name)]);
    }
}

#[test]
fn a_short_fitting_subdirectory_can_use_the_last_few_bytes() {
    let (_scratch, prefix, base, root) = limited(10);
    let first = reserve(&root, &base, None, &[(1, "Film/a.mkv")]).expect("fits");
    assert_eq!(paths(&first), ["Film/a.mkv"]);
    assert_eq!(fs::read(prefix.join("Film/a.mkv")).expect("exact"), b"");
}

#[cfg(target_os = "macos")]
#[test]
fn system_aliases_leave_room_for_the_expanded_path() {
    use std::path::Path;
    for alias in ["/tmp", "/var"] {
        let short = crate::os::open_lineage(Path::new(alias), ".ito-owner").expect("alias");
        let long = format!("/private{alias}");
        assert_eq!(short.payload_bytes(), SYSTEM - long.len() - 2);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_decomposed_leaf_can_still_use_its_verified_shorter_spelling() {
    use unicode_normalization::UnicodeNormalization;
    let (_scratch, prefix, base, root) = limited(31);
    let name = "é".repeat(12) + ".mkv";
    let longer: String = name.nfd().collect();
    let files = reserve(&root, &base, None, &[(1, &name)]).expect("fits");
    let parent = File::open(&prefix).expect("open parent");
    rustix::fs::renameat(&parent, name.as_str(), &parent, "other").expect("intermediate");
    rustix::fs::renameat(&parent, "other", &parent, longer.as_str()).expect("decompose");
    assert_eq!(
        root.locate(&base, &files).expect("verified"),
        [Some(name.clone())]
    );
    assert_eq!(fs::read(prefix.join(name)).expect("external read"), b"");
}

#[test]
fn a_longer_root_never_reassigns_a_previously_admitted_object() {
    let (_scratch, prefix, base, root) = limited(31);
    let name = "x".repeat(27) + ".mkv";
    let selected = reserve(&root, &base, None, &[(1, &name)]).expect("selected");
    assert!(root.fits_output(&name));
    fs::write(prefix.join(&name), b"original").expect("original bytes");
    root.close();
    let mut longer = prefix.clone().into_os_string();
    longer.push("x");
    let longer = PathBuf::from(longer);
    fs::rename(&prefix, &longer).expect("move root");
    let root = Root::open_downloads(&longer)
        .expect("reopen")
        .expect("registered");
    assert_eq!(
        root.locate(&base, &selected).expect("still present"),
        [Some(name.clone())]
    );
    assert!(!root.fits_output(&name));
    drop(
        root.pin_payloads(&base, &selected)
            .expect("retained custody"),
    );
    root.close();
    fs::rename(&longer, &prefix).expect("put back");
    let root = Root::open_downloads(&prefix)
        .expect("return")
        .expect("registered");
    assert!(root.fits_output(&name));
    assert_eq!(
        root.locate(&base, &selected).expect("visible again"),
        [Some(name.clone())]
    );
    assert_eq!(fs::read(prefix.join(name)).expect("unchanged"), b"original");
}

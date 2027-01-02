//! A directory entry is a hint only. One search covers
//! all missing names under one pinned parent, even across intervening IDs.

use super::*;

mod complete;

thread_local! {
    static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(in crate::container::saved) fn scanning() {
    SCANS.set(SCANS.get() + 1);
}

#[test]
fn pinning_the_original_needs_no_scan_and_a_case_only_change_reports_the_real_leaf() {
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "Album/Track")]).expect("choice");
    SCANS.set(0);
    drop(root.pin_payloads(&base, &files).expect("original"));
    assert_eq!(SCANS.get(), 0);
    let album = scratch.0.join("Album");
    fs::rename(album.join("Track"), album.join("other")).expect("intermediate");
    fs::rename(album.join("other"), album.join("TRACK")).expect("change case");
    assert_eq!(
        root.locate(&base, &files).expect("lookup"),
        [Some("Album/TRACK".into())]
    );
    #[cfg(windows)]
    assert_eq!(SCANS.get(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn only_a_verified_equivalent_original_survives_filesystem_decomposition_over_the_limit() {
    use rustix::fs::renameat;
    use unicode_normalization::UnicodeNormalization;
    let deep = [
        "a".repeat(255),
        "b".repeat(255),
        "c".repeat(255),
        "d".repeat(90),
    ]
    .join("/");
    for (directory, letters) in [("Album", 86), (&deep, 80)] {
        let (scratch, base, mut root) = output();
        root.use_relative_limit();
        let leaf = "é".repeat(letters);
        let decomposed: String = leaf.nfd().collect();
        let path = format!("{directory}/{leaf}");
        let files = reserve(&root, &base, None, &[(1, &path)]).expect("choice");
        assert_eq!(paths(&files), [path.as_str()]);
        assert_eq!(
            SavedFile::check_path(&format!("{directory}/{decomposed}")),
            Err(StoreFailure::InvalidPlan)
        );
        let anchor = Anchor::attach(&scratch.0, root.profile()).expect("anchor");
        let token = base.name();
        let output = Output {
            anchor: &anchor,
            token: &token,
        };
        let (parent, _, _) = output.parent(&path).expect("directory");
        renameat(&parent, leaf.as_str(), &parent, "other").expect("intermediate");
        renameat(&parent, "other", &parent, decomposed.as_str()).expect("decompose");
        assert_eq!(
            root.locate(&base, &files).expect("equivalent"),
            [Some(path.clone())]
        );
        let mut wrong = files.clone();
        wrong[0].artifact.identity = crate::stamp::issue().expect("different token");
        assert_eq!(root.locate(&base, &wrong).expect("unverified"), [None]);
        renameat(&parent, decomposed.as_str(), &parent, "other").expect("intermediate");
        renameat(
            &parent,
            "other",
            &parent,
            decomposed.to_uppercase().as_str(),
        )
        .expect("case change");
        assert_eq!(
            root.locate(&base, &files).expect("different spelling"),
            [None]
        );
    }
}

#[test]
fn two_interleaved_directories_need_only_two_searches_and_never_swap_claims() {
    let (scratch, base, root) = output();
    let files = reserve(
        &root,
        &base,
        None,
        &[
            (1, "Album/a/x"),
            (2, "Album/b/y"),
            (3, "Album/a/y"),
            (4, "Album/b/x"),
            (5, "Album/a/z"),
        ],
    )
    .expect("allocation");
    let a = scratch.0.join("Album/a");
    let b = scratch.0.join("Album/b");
    fs::rename(a.join("x"), a.join("next")).expect("move first");
    fs::rename(a.join("y"), a.join("x")).expect("second takes first's old spelling");
    fs::write(a.join("y"), b"stranger").expect("unrelated replacement");
    fs::rename(b.join("x"), b.join(".hidden")).expect("forbidden spelling");
    fs::rename(b.join("y"), b.join("next")).expect("same leaf, other parent");
    fs::rename(a.join("z"), b.join("z")).expect("move out of original directory");
    SCANS.set(0);
    assert_eq!(
        root.locate(&base, &files).expect("lookup"),
        [
            Some("Album/a/next".into()),
            Some("Album/b/next".into()),
            Some("Album/a/x".into()),
            None,
            None,
        ]
    );
    assert_eq!(fs::read(a.join("y")).expect("untouched"), b"stranger");
    assert_eq!(SCANS.get(), 2);
}

#[test]
fn the_same_inode_number_cannot_lend_a_stamp_to_another_member() {
    let (scratch, base, root) = output();
    let mut files =
        reserve(&root, &base, None, &[(1, "Album/one"), (2, "Album/two")]).expect("allocation");
    fs::rename(scratch.0.join("Album/two"), scratch.0.join("Album/new")).expect("rename");
    // Simulate reuse after deletion. A different claim still names this inode.
    fs::remove_file(scratch.0.join("Album/one")).expect("lost first");
    let second = files[1].saved.as_ref().expect("second").inode;
    files[0].saved.as_mut().expect("first").inode = second;
    SCANS.set(0);
    assert_eq!(
        root.locate(&base, &files).expect("lookup"),
        [None, Some("Album/new".into())]
    );
    assert_eq!(SCANS.get(), 1);
    assert_eq!(
        root.pin_payloads(&base, &files).err(),
        Some(StoreFailure::Unauthorized)
    );
}

#[test]
fn renamed_members_past_four_thousand_entries_are_found_by_one_scan_even_at_recheck() {
    let (scratch, base, root) = output();
    reserve(&root, &base, None, &[(1, "Album/start")]).expect("directory");
    fs::remove_file(scratch.0.join("Album/start")).expect("empty directory");
    let anchor = Anchor::attach(&scratch.0, root.profile()).expect("anchor");
    let token = base.name();
    let output = Output {
        anchor: &anchor,
        token: &token,
    };
    let (parent, _, owner) = output.parent("Album/start").expect("directory");
    for index in 0..=4096 {
        os::create_file(&parent, &format!("entry-{index}")).expect("populate");
    }
    // Discover the actual order instead of assuming creation or lexical order.
    let mut count = 0;
    let mut last = Vec::new();
    os::entries(&parent, 4097, |name, inode| {
        count += 1;
        if count >= 4096 {
            last.push((name.to_str().expect("ASCII").to_owned(), inode));
        }
        Ok(false)
    })
    .expect("order");
    assert_eq!(count, 4097);
    let mut files = Vec::new();
    for ((leaf, inode), slot) in last.iter().zip(2..=3) {
        let id = FileId::new(slot).expect("id");
        let mut file = Payload::new(id, crate::stamp::issue().expect("token"));
        let handle = os::open_file(&parent, leaf, OpenMode::Positioned).expect("object");
        output
            .file_stamp(&parent, id, &file.artifact, file.artifact.identity)
            .expect("stamp")
            .install(&handle)
            .expect("bind");
        file.saved = Some(SavedFile {
            parent: owner,
            identity: file.artifact.identity,
            path: format!("Album/missing-{slot}"),
            inode: std::num::NonZeroU128::new(*inode),
        });
        files.push(file);
    }
    let end = format!("Album/{}", last[0].0);
    let next = format!("Album/{}", last[1].0);
    SCANS.set(0);
    assert_eq!(
        root.locate(&base, &files).expect("renamed"),
        [Some(end.clone()), Some(next.clone())]
    );
    assert_eq!(SCANS.get(), 1);
    SCANS.set(0);
    drop(
        root.pin_payloads(&base, &files)
            .expect("adopt both on initial pin"),
    );
    assert_eq!(SCANS.get(), 1);
    let recovery = ito_ports::files::DrainLease::acquire(&root, base.clone())
        .expect("exclusive")
        .replace_missing(files.clone(), &[])
        .expect("both current");
    assert!(recovery.verified().3 == files);
    drop(recovery);
    assert!(!scratch.0.join("Album/missing-3").exists());
    files[1].saved.as_mut().expect("location").path = next.clone();
    assert_eq!(
        root.locate(&base, &files).expect("original"),
        [Some(end), Some(next)]
    );
}

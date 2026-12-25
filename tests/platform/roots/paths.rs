//! No spelling, link or object substitution may redirect a previously
//! authorized path. Group rejection must leave existing files untouched.

use std::{fs, io::Read};

use ito_ports::{
    files::{FileKind, FileRoot, MAX_COMPONENT_BYTES, MAX_TARGETS, Target},
    store::StoreFailure,
};
use tempfile::tempdir;

#[cfg(windows)]
use super::windows;
use super::{payload, registered};

#[test]
fn invalid_names_and_collisions_fail_before_allocating_a_container() {
    let (temp, root) = registered();
    let count = || fs::read_dir(temp.path()).expect("root contents").count();
    let initial = count();
    let long = "a".repeat(MAX_COMPONENT_BYTES + 1);
    for path in [
        "",
        ".",
        "..",
        "..//etc",
        "a/../secret",
        "a/./b",
        "/etc",
        "a/",
        "a//b",
        "a\\b",
        "C:/name",
        "x:stream",
        "CON.txt",
        "AUX",
        "com1",
        "LPT².dat",
        "x. ",
        "end.",
        "a\0b",
        "line\nfeed",
        &long,
    ] {
        assert!(
            root.prepare(&[payload("legitimate"), payload(path)])
                .is_err()
        );
    }
    for (left, right) in [
        ("Name", "name"),
        ("Zoë", "Zoe\u{308}"),
        ("Å/t", "a\u{30a}/t"),
        ("nested", "nested/path"),
        ("A/b", "a"),
        ("same", "same"),
    ] {
        assert!(root.prepare(&[payload(left), payload(right)]).is_err());
        assert!(root.prepare(&[payload(right), payload(left)]).is_err());
    }
    assert!(root.prepare(&[]).is_err());
    assert_eq!(count(), initial);
}

#[test]
fn a_boundary_file_counts_towards_the_same_limit_as_the_selected_payloads() {
    let (temp, root) = registered();
    let count = || fs::read_dir(temp.path()).expect("root contents").count();
    let mut targets: Vec<_> = (1..MAX_TARGETS)
        .map(|slot| payload(&format!("file-{slot}")))
        .collect();
    targets.push(Target {
        path: "boundary".into(),
        kind: FileKind::Boundary,
    });
    let group = root.prepare(&targets).expect("exactly at the limit");
    assert_eq!(group.artifacts.len(), MAX_TARGETS);
    let directory = temp.path().join(group.name());
    for (artifact, expected) in group.artifacts.iter().zip(&targets) {
        assert!(artifact.target == *expected);
        assert!(directory.join(&expected.path).is_file());
    }

    let before = count();
    targets.push(payload("one-more"));
    assert!(matches!(
        root.prepare(&targets),
        Err(StoreFailure::OutOfRange)
    ));
    assert_eq!(count(), before);
}

#[test]
fn distinct_prefixes_are_legal_and_retry_prepares_a_new_empty_group() {
    let (temp, root) = registered();
    let targets = [payload("part"), payload("part-1/a"), payload("part-1/b")];
    let first = root.prepare(&targets).expect("first group");
    let second = root.prepare(&targets).expect("independent group");
    assert_ne!(first.container, second.container);
    assert_ne!(first.name(), second.name());
    assert_eq!(first.root, second.root);
    assert_eq!(first.name().len(), 32);
    let mut writer = root.write_handle(&first).expect("first writer");
    writer.write_all(1, b"first").expect("write");
    writer.close().expect("close");
    for (file, other) in first.artifacts.iter().zip(&second.artifacts) {
        assert_ne!(file.identity, other.identity);
        assert_ne!(file.identity, first.root);
        let path = temp.path().join(second.name()).join(&other.target.path);
        assert_eq!(fs::read(path).expect("fresh"), b"");
    }
}

#[test]
fn symlink_swaps_at_every_depth_and_hard_links_invalidate_existing_leases() {
    let (temp, root) = registered();
    let manifest = root.prepare(&[payload("dir/data")]).expect("prepare");
    let mut writer = root.write_handle(&manifest).expect("writer");
    let mut reader = root.reader(&manifest, 0).expect("reader");
    let outside = tempdir().expect("unmanaged");
    let external = outside.path().join("data");
    fs::write(&external, b"private").expect("external file");
    let container = temp.path().join(manifest.name());
    let directory = container.join("dir");
    let leaf = directory.join("data");
    let alias = outside.path().join("hardlink");
    #[cfg(windows)]
    {
        windows::pinned(&leaf);
        windows::pinned(&container);
        windows::untrust(&leaf);
        assert!(writer.write_all(0, b"never").is_err());
        assert!(reader.read(&mut [0; 8]).is_err());
        drop((writer, reader));
        windows::restore(&leaf);
    }
    for (victim, destination) in [
        (&leaf, &external),
        (&directory, &outside.path().to_owned()),
        (&container, &outside.path().to_owned()),
    ] {
        let saved = temp.path().join("original");
        fs::rename(victim, &saved).expect("move original");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(destination, victim).expect("link substitution");
            assert!(writer.write_all(0, b"never").is_err());
            assert!(reader.read(&mut [0; 8]).is_err());
        }
        #[cfg(windows)]
        if victim == &leaf {
            fs::hard_link(destination, victim).expect("file substitution");
        } else {
            windows::junction(destination, victim);
        }
        assert!(root.reader(&manifest, 0).is_err());
        #[cfg(windows)]
        assert!(root.write_handle(&manifest).is_err());
        if cfg!(windows) && victim != &leaf {
            fs::remove_dir(victim).expect("remove junction");
        } else {
            fs::remove_file(victim).expect("remove test link");
        }
        fs::rename(saved, victim).expect("restore original");
    }
    fs::hard_link(&leaf, &alias).expect("link original file");
    #[cfg(unix)]
    {
        assert!(writer.write_all(0, b"never").is_err());
        assert!(reader.read(&mut [0; 8]).is_err());
        drop((writer, reader));
    }
    assert!(root.write_handle(&manifest).is_err());
    root.drain(&manifest)
        .expect("exclusion does not require a trusted path")
        .close();
    assert_eq!(fs::read(&alias).expect("untouched"), b"");
    assert_eq!(fs::read(&external).expect("external untouched"), b"private");
}

#[test]
fn replacing_one_file_rejects_the_entire_group_and_releases_earlier_locks() {
    let (temp, root) = registered();
    let manifest = root
        .prepare(&[payload("a"), payload("b")])
        .expect("prepare");
    let container = temp.path().join(manifest.name());
    let saved = container.join("saved");
    let last = container.join("b");
    fs::rename(&last, &saved).expect("detach second file");
    fs::write(&last, b"replacement").expect("new object");
    assert!(root.write_handle(&manifest).is_err());
    root.drain(&manifest)
        .expect("exclusion does not require a trusted path")
        .close();
    assert_eq!(fs::read(&last).expect("untouched"), b"replacement");
    fs::rename(&saved, &last).expect("restore second file");
    root.drain(&manifest)
        .expect("earlier locks released")
        .close();
    root.write_handle(&manifest)
        .expect("group restored")
        .close()
        .expect("sync");
}

#[test]
fn forged_keys_paths_and_objects_never_grant_handles() {
    let (_temp, root) = registered();
    let manifest = root.prepare(&[payload("item")]).expect("prepare");
    let other = root.prepare(&[payload("other")]).expect("different tokens");
    for mutate in 0..5 {
        let mut forged = manifest.clone();
        match mutate {
            0 => forged.artifacts[0].target.path = "../item".into(),
            1 => forged.artifacts[0].key = "different".into(),
            2 => forged.artifacts[0].identity = other.artifacts[0].identity,
            3 => forged.root = other.container,
            _ => forged.container = other.container,
        }
        assert!(root.write_handle(&forged).is_err());
        assert!(root.reader(&forged, 0).is_err());
        assert!(root.drain(&forged).is_err());
    }
}

#[test]
fn an_unmarked_replacement_never_inherits_the_original_token() {
    let (temp, root) = registered();
    let manifest = root.prepare(&[payload("item")]).expect("prepare");
    let path = temp.path().join(manifest.name()).join("item");
    fs::remove_file(&path).expect("unlink test target");
    fs::write(&path, b"unrelated").expect("unmarked file");
    assert!(root.reader(&manifest, 0).is_err());
    assert!(root.write_handle(&manifest).is_err());
    root.drain(&manifest)
        .expect("exclusion does not require a trusted path")
        .close();
    assert_eq!(fs::read(path).expect("untouched"), b"unrelated");
}

//! Registration checks containment in both directions, including while
//! another process is starting and after all its locks have been released.

#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::{fs, path::Path, sync::Barrier, thread};

use ito_contracts::{ManagedDir, create_private_directory};
use ito_fs::{Root, WriteHandle};
use ito_ports::{files::FileRoot, store::StoreFailure};

#[cfg(windows)]
use super::windows;
use super::{payload, profile, registered};

#[test]
fn a_private_directory_starts_empty_and_never_replaces_an_existing_entry() {
    let parent = ManagedDir::new().expect("workspace");
    let path = parent.path().join("private");
    assert!(ito_fs::create_private_directory(&path.join("child")).is_err());
    assert!(!path.exists());
    ito_fs::create_private_directory(&path).expect("private directory");
    assert_eq!(fs::read_dir(&path).expect("no seal").count(), 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = path.metadata().expect("directory").permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
    let root = Root::register(&path, profile(1)).expect("register");
    let identity = root.identity().expect("new identity");
    assert!(ito_fs::create_private_directory(&path).is_err());
    assert_eq!(root.identity(), Ok(identity));
}

#[test]
fn competing_hosts_have_one_winner_and_ownership_persists_after_close() {
    let temp = ManagedDir::new().expect("temporary root");
    let gate = Barrier::new(8);
    let winners = thread::scope(|threads| {
        let workers = (1..=8)
            .map(|number| {
                let path = temp.path();
                let start = &gate;
                threads.spawn(move || {
                    start.wait();
                    Root::register(path, profile(number))
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .filter_map(|worker| worker.join().expect("register").ok())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    let owner = winners[0].profile();
    let original = winners[0].identity().expect("winner");
    assert_eq!(
        Root::register(temp.path(), owner).err(),
        Some(StoreFailure::Busy)
    );
    drop(winners);
    assert_eq!(
        Root::register(temp.path(), profile(9)).err(),
        Some(StoreFailure::Unauthorized)
    );
    let reopened = Root::register(temp.path(), owner).expect("original host");
    assert_eq!(reopened.identity(), Ok(original));
}

#[test]
fn a_child_blocks_its_ancestors_but_allows_siblings_and_rejects_descendants() {
    let parent = ManagedDir::new().expect("parent");
    let path = parent.path().join("one");
    let sibling = parent.path().join("two");
    create_private_directory(&path).expect("first directory");
    create_private_directory(&sibling).expect("sibling directory");
    let child = Root::register(&path, profile(1)).expect("child root");
    assert_eq!(
        Root::register(parent.path(), profile(2)).err(),
        Some(StoreFailure::Busy)
    );
    let other = Root::register(&sibling, profile(2)).expect("sibling root");
    let nested = path.join("nested");
    assert!(ito_fs::create_private_directory(&nested).is_err());
    // A different application can still plant an untrusted directory.
    fs::create_dir(&nested).expect("descendant");
    assert!(Root::register(&nested, profile(3)).is_err());
    child.close();
    other.close();
    assert_eq!(
        Root::register(&nested, profile(3)).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        Root::register(parent.path(), profile(3)).err(),
        Some(StoreFailure::Unauthorized)
    );
}

#[test]
fn symlinks_and_untrusted_roots_cannot_be_adopted() {
    let parent = ManagedDir::new().expect("parent");
    let path = parent.path().join("real");
    let link = parent.path().join("alias");
    create_private_directory(&path).expect("real directory");
    #[cfg(unix)]
    symlink(&path, &link).expect("directory link");
    #[cfg(windows)]
    windows::junction(&path, &link);
    assert!(ito_fs::create_private_directory(&link.join("child")).is_err());
    assert!(!path.join("child").exists());
    for candidate in [Path::new("/"), Path::new("."), &link, &path.join("../real")] {
        assert!(Root::register(candidate, profile(1)).is_err());
    }
    create_private_directory(&path.join("child")).expect("child");
    assert!(Root::register(&link.join("child"), profile(1)).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(0o777);
        fs::set_permissions(path.join("child"), permissions).expect("untrusted child permissions");
    }
    #[cfg(windows)]
    windows::untrust(&path.join("child"));
    assert!(Root::register(&path.join("child"), profile(1)).is_err());
    fs::write(path.join("keep"), b"existing").expect("user file");
    assert!(Root::register(&path, profile(1)).is_err());
    assert_eq!(fs::read(path.join("keep")).expect("untouched"), b"existing");
}

#[test]
fn moving_an_ancestor_or_replacing_the_owner_invalidates_live_handles() {
    let parent = ManagedDir::new().expect("parent");
    let intermediate = parent.path().join("intermediate");
    let path = intermediate.join("root");
    create_private_directory(&intermediate).expect("ancestor");
    create_private_directory(&path).expect("nested workspace");
    let root = Root::register(&path, profile(1)).expect("register");
    let manifest = root.prepare(&[payload("item")]).expect("prepare");
    let mut writer = root.write_handle(&manifest).expect("writer");
    let moved = parent.path().join("moved");
    #[cfg(windows)]
    {
        windows::pinned(&intermediate);
        windows::untrust(&path);
        assert!(root.identity().is_err());
        assert!(writer.write_all(0, b"never").is_err());
        drop((writer, root));
    }
    fs::rename(&intermediate, &moved).expect("move ancestor");
    create_private_directory(&intermediate).expect("replacement ancestor");
    create_private_directory(&path).expect("replacement");
    #[cfg(unix)]
    {
        assert!(root.identity().is_err());
        assert!(writer.write_all(0, b"never").is_err());
    }
    assert!(WriteHandle::attach(&path, profile(1), &manifest).is_err());
    assert!(!path.join(manifest.name()).exists());
    let original = moved.join("root").join(manifest.name()).join("item");
    assert_eq!(fs::read(original).expect("untouched"), b"");
}

#[test]
fn an_ancestor_replaced_by_a_link_to_itself_invalidates_live_handles() {
    let parent = ManagedDir::new().expect("parent");
    let intermediate = parent.path().join("intermediate");
    let path = intermediate.join("root");
    create_private_directory(&intermediate).expect("ancestor");
    create_private_directory(&path).expect("nested workspace");
    let root = Root::register(&path, profile(1)).expect("register");
    let manifest = root.prepare(&[payload("item")]).expect("prepare");
    let mut writer = root.write_handle(&manifest).expect("writer");
    let moved = parent.path().join("moved");
    #[cfg(windows)]
    {
        windows::pinned(&intermediate);
        writer.flush().expect("ancestor still pinned");
        drop((writer, root));
    }
    fs::rename(&intermediate, &moved).expect("move ancestor");
    #[cfg(unix)]
    symlink(&moved, &intermediate).expect("link back");
    #[cfg(windows)]
    windows::junction(&moved, &intermediate);
    assert!(path.join(manifest.name()).join("item").exists());
    #[cfg(unix)]
    {
        assert_eq!(root.identity(), Err(StoreFailure::Unauthorized));
        assert_eq!(
            writer.write_all(0, b"never"),
            Err(StoreFailure::Unauthorized)
        );
    }
    #[cfg(windows)]
    assert_eq!(
        Root::register(&path, profile(1)).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(WriteHandle::attach(&path, profile(1), &manifest).is_err());
    assert_eq!(
        fs::read(path.join(manifest.name()).join("item")).expect("untouched"),
        b""
    );
}

#[test]
fn a_copied_seal_cannot_authorize_a_different_root_or_an_external_writer() {
    let (temp, root) = registered();
    let other = ManagedDir::new().expect("unowned");
    let manifest = root.prepare(&[payload("item")]).expect("prepare");
    assert!(WriteHandle::attach(other.path(), profile(1), &manifest).is_err());
    assert_eq!(fs::read_dir(other.path()).expect("still empty").count(), 0);
    let seal = temp.path().join(".ito-owner");
    fs::copy(&seal, other.path().join(".ito-owner")).expect("copy");
    assert!(Root::register(other.path(), profile(1)).is_err());
    assert!(WriteHandle::attach(temp.path(), profile(2), &manifest).is_err());
    let old = temp.path().join("old");
    #[cfg(windows)]
    {
        windows::pinned(&seal);
        root.close();
    }
    fs::rename(&seal, &old).expect("detach");
    fs::copy(&old, &seal).expect("replacement");
    #[cfg(unix)]
    {
        assert!(root.identity().is_err());
        assert!(root.write_handle(&manifest).is_err());
    }
    #[cfg(windows)]
    assert!(Root::register(temp.path(), profile(1)).is_err());
    assert!(WriteHandle::attach(temp.path(), profile(1), &manifest).is_err());
}

#[test]
fn the_volume_decides_whether_alternate_root_spellings_share_one_lock() {
    let parent = ManagedDir::new().expect("workspace");
    let name = parent.path().join("Résumé");
    let alternate = parent.path().join("RE\u{301}SUME\u{301}");
    create_private_directory(&name).expect("directory");
    let original = Root::register(&name, profile(1)).expect("original");
    if alternate.exists() {
        assert_eq!(
            Root::register(&alternate, profile(2)).err(),
            Some(StoreFailure::Busy)
        );
        original.close();
        assert_eq!(
            Root::register(&alternate, profile(2)).err(),
            Some(StoreFailure::Unauthorized)
        );
    } else {
        create_private_directory(&alternate).expect("independent directory");
        let second = Root::register(&alternate, profile(2)).expect("separate roots");
        assert_ne!(original.identity(), second.identity());
    }
}

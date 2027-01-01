//! Validate the complete set before taking the first database or directory lock.

use super::*;
use ito_fs::Root;

#[test]
fn root_names_are_bounded_separate_and_checked_before_registration() {
    let temp = tempfile::tempdir().expect("workspace");
    let names: Vec<_> = (0..9).map(|n| temp.path().join(n.to_string())).collect();
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), &names[0]);
    options
        .clone()
        .additional_roots(&names[1..8])
        .expect("eight");
    assert!(matches!(
        options.clone().additional_roots(&names[1..]),
        Err(ProfileError::Storage(StoreFailure::OutOfRange))
    ));
    for paths in [
        vec![names[0].clone()],
        vec![names[0].join("nested")],
        vec![names[1].clone(), names[1].clone()],
        vec![names[2].join("nested"), names[2].clone()],
        vec![names[2].join("../another")],
        vec![temp.path().join("db")],
        vec![PathBuf::from("relative")],
    ] {
        assert!(matches!(
            options.clone().additional_roots(&paths),
            Err(ProfileError::Storage(StoreFailure::InvalidPlan))
        ));
    }
    assert_eq!(temp.path().read_dir().expect("unchanged").count(), 0);
}

#[test]
fn a_busy_second_root_releases_the_first_before_opening_the_database() {
    let temp = tempfile::tempdir().expect("workspace");
    let owner = ProfileId::new(5).expect("profile");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    Root::register_downloads(&first, owner)
        .expect("first")
        .close();
    let held = Root::register_downloads(&second, owner).expect("held");
    let options = ProfileOptions::new(temp.path().join("tasks.db"), &first)
        .additional_roots(std::slice::from_ref(&second))
        .expect("options");
    assert!(matches!(
        options.open_roots(),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
    Root::open_downloads(&first)
        .expect("not held")
        .expect("sealed")
        .close();
    drop(held);
    let inspected = options.open_roots().expect("both sealed");
    assert_eq!(inspected.expected(), Some(owner));
    assert_eq!(inspected.identities().count(), 2);
    assert!(!options.database.exists());
    drop(inspected);
    let other = ProfileId::new(6).expect("other");
    assert!(matches!(
        options.expected(other).open_roots(),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    ));
}

#[test]
fn ordering_changes_the_default_only_and_an_unlisted_token_cannot_fall_back() {
    use ito_ports::files::FileIdentity;
    let temp = tempfile::tempdir().expect("workspace");
    let owner = ProfileId::new(9).expect("profile");
    let db = temp.path().join("tasks.db");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    let options = ProfileOptions::new(&db, &first)
        .additional_roots(std::slice::from_ref(&second))
        .expect("two");
    let created = options.create_roots(owner).expect("register");
    assert!(created.check_containers(&[]).expect("empty"));
    let a = created.select(None).expect("default").token;
    let b = created.select(Some(&second)).expect("named").token;
    assert_ne!(a, b);
    drop(created);
    let reversed = ProfileOptions::new(&db, &second)
        .additional_roots(std::slice::from_ref(&first))
        .expect("reversed");
    let restored = reversed
        .open_roots()
        .expect("inspect")
        .registered()
        .expect("all");
    assert_eq!(restored.select(None).expect("new default").token, b);
    assert_eq!(restored.by_token(a).expect("original").path, first);
    assert_eq!(restored.by_token(b).expect("original").path, second);
    assert!(matches!(
        restored.select(Some(temp.path())),
        Err(StoreFailure::Unauthorized)
    ));
    let foreign = (1..=3)
        .filter_map(FileIdentity::new)
        .find(|root| *root != a && *root != b)
        .expect("foreign");
    assert!(matches!(
        restored.by_token(foreign),
        Err(StoreFailure::Unauthorized)
    ));
    std::fs::write(first.join(".ito/extra"), b"unknown").expect("not inventoried");
    assert!(
        !restored
            .check_containers(&[])
            .expect("unknown on nondefault")
    );
}

#[test]
fn restore_refuses_an_extra_unregistered_root_without_creating_a_seal() {
    let temp = tempfile::tempdir().expect("workspace");
    let owner = ProfileId::new(2).expect("profile");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    crate::create_private_directory(&second).expect("empty");
    Root::register_downloads(&first, owner)
        .expect("first")
        .close();
    let options = ProfileOptions::new(temp.path().join("tasks.db"), &first)
        .additional_roots(std::slice::from_ref(&second))
        .expect("two");
    let inspected = options.open_roots().expect("inspect");
    assert_eq!(inspected.identities().count(), 1);
    assert!(matches!(
        inspected.registered(),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    ));
    assert_eq!(second.read_dir().expect("unchanged").count(), 0);
    let added = options
        .open_roots()
        .expect("release on error")
        .register(owner)
        .expect("add");
    assert_eq!(added.select(Some(&second)).expect("selected").path, second);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn desktop_roots_bound_the_components_retained_for_each_directory() {
    let repeated = "/".repeat(8192);
    let options = ProfileOptions::new("/db", format!("/first{repeated}data"));
    let options = options
        .additional_roots(&[PathBuf::from(format!("/second{repeated}data"))])
        .expect("separate roots with redundant separators");
    assert_eq!(options.root.as_os_str(), "/first/data");
    assert_eq!(options.additional[0].as_os_str(), "/second/data");
    for path in [
        format!("/first{repeated}data"),
        format!("/first{repeated}data/b"),
        format!("/second{repeated}../b"),
    ] {
        assert!(matches!(
            options.clone().additional_roots(&[PathBuf::from(path)]),
            Err(ProfileError::Storage(StoreFailure::InvalidPlan))
        ));
    }
    for length in [4095, 4096] {
        let path = PathBuf::from(format!("{repeated}{}", "a".repeat(length)));
        let result = options.clone().additional_roots(&[path]);
        if length == 4095 {
            assert_eq!(
                result.expect("exact limit").additional[0].as_os_str().len(),
                4096
            );
        } else {
            assert!(matches!(
                result,
                Err(ProfileError::Storage(StoreFailure::OutOfRange))
            ));
        }
    }
}

//! An eligible group near the DOS path limit can lack room to quarantine
//! a member. The original must never be erased in place.

use super::*;
use std::os::windows::ffi::OsStrExt;

#[test]
fn an_absolute_isolation_name_at_259_units_is_accepted_and_260_is_a_local_conflict() {
    let scratch = tempfile::tempdir().expect("parent");
    let parent = scratch.path().as_os_str().encode_wide().count();
    for length in [176, 177, 180] {
        let name = "a".repeat(length - parent - 3) + "🗂";
        let path = scratch.path().join(name);
        assert_eq!(path.as_os_str().encode_wide().count(), length);
        let root = Root::register_downloads(&path, ProfileId::new(1).expect("profile"))
            .expect("registered");
        let base = root
            .prepare(&[
                Target {
                    kind: FileKind::Boundary,
                    path: "edge".into(),
                },
                Target {
                    kind: FileKind::Control,
                    path: "checkpoint".into(),
                },
            ])
            .expect("both originals fit");
        let drain = root.drain(&base).expect("lock fits");
        let member = DeletionMember::Internal { index: 0 };
        let container = path.join(".ito").join(base.name());
        if length == 176 {
            root.isolate(&drain, &base, &member)
                .expect("last unit fits");
            assert_eq!(root.deletion_location(&drain, &base, &member), Ok(Isolated));
            let slot = fs::read_dir(&container)
                .expect("folder")
                .map(|e| e.expect("name").path())
                .find(|p| !p.ends_with("checkpoint"))
                .expect("slot");
            assert_eq!(slot.as_os_str().encode_wide().count(), 259);
            root.erase(&drain, &base, &member).expect("checked slot");
            assert_eq!(root.deletion_location(&drain, &base, &member), Ok(Absent));
        } else {
            assert_eq!(root.deletion_location(&drain, &base, &member), Ok(Conflict));
            assert!(root.isolate(&drain, &base, &member).is_err());
            assert!(root.erase(&drain, &base, &member).is_err());
            assert!(container.join("edge").is_file());
        }
        assert!(container.join("checkpoint").is_file());
    }
    scratch.close().expect("all handles closed");
}

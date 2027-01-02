//! Multiple live leases must continue with a low descriptor allowance.
//! Only an isolated test child is allowed to change its soft limit.

use super::*;
use ito_ports::files::{ManagedWrite, ReadHandle};

#[test]
fn eight_large_groups_rotate_and_reselect_with_all_leases_live() {
    #[cfg(unix)]
    {
        const CHILD: &str = "ITO_FS_LIMITED_GROUPS";
        if std::env::var_os(CHILD).is_none() {
            const TEST: &str = concat!(
                "container::saved::tests::reservations::pressure::",
                "eight_large_groups_rotate_and_reselect_with_all_leases_live"
            );
            let output = crate::guard::children::output(
                std::process::Command::new("/bin/sh")
                    .args([
                        "-c",
                        r#"current=$(ulimit -S -n) || exit 1
if [ "$current" = unlimited ] || [ "$current" -gt 256 ]; then
    ulimit -S -n 256 || exit 1
fi
exec "$@""#,
                        "ito-fs",
                    ])
                    .arg(std::env::current_exe().expect("test executable"))
                    .arg("--exact")
                    .arg(TEST)
                    .arg("--nocapture")
                    .env(CHILD, "1"),
            );
            assert!(output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("all groups closed"),
                "{output:?}"
            );
            return;
        }
    }

    let (_dir, first, root) = output();
    root.configure_files(Arc::new(Journal::default()), crate::OpenFiles::new(36))
        .expect("profile");
    let mut active = Vec::new();
    for index in 0..8 {
        let base = if index == 0 {
            first.clone()
        } else {
            root.prepare(&[Target {
                path: "edge".into(),
                kind: FileKind::Boundary,
            }])
            .expect("group")
        };
        let files = reserved(&root, &base, 8193);
        let mut writer = root.write_handle(&base).expect("start");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("selection"))
            .expect("install");
        active.push((writer, base, files));
    }
    for (writer, base, files) in &mut active {
        for slot in [0, 256, 1999, 8191] {
            writer
                .write_payload_at(files[slot].file_id, 0, b"x")
                .expect("write");
        }
        writer.sync_pins().expect("pause");
        writer
            .install_payloads(root.pin_payloads(base, &files[256..]).expect("changed"))
            .expect("reselect");
        assert_eq!(
            writer.write_payload_at(files[0].file_id, 0, b"late"),
            Err(StoreFailure::Unauthorized)
        );
        let mut byte = [0];
        writer
            .read_payload_at(files[8191].file_id, 0, &mut byte)
            .expect("resumed");
        assert_eq!(byte, *b"x");
        assert!(root.pinned_payloads() <= 8 * 3 + 36);
        assert!(matches!(root.drain(base), Err(StoreFailure::Busy)));
    }
    for (writer, base, files) in active {
        writer.close().expect("shutdown");
        let mut reader = root.read_group(&base, &files).expect("reopen");
        let mut byte = [0];
        reader
            .read_payload_at(files[1999].file_id, 0, &mut byte)
            .expect("play");
        assert_eq!(byte, *b"x");
        reader.close().expect("release");
        drop(root.drain(&base).expect("drain"));
    }
    assert_eq!(root.pinned_payloads(), 0);
    println!("all groups closed");
}

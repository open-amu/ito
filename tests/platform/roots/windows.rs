//! Windows keeps live handles open without delete sharing. Assert this
//! protection before simulating changes to a still-pinned object.

use std::{fs, os::windows::process::CommandExt, path::Path, process::Command};

pub(super) fn pinned(path: &Path) {
    let moved = path.with_extension("moved");
    let error = fs::rename(path, &moved).expect_err("no delete sharing");
    assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
    assert!(path.exists() && !moved.exists());
}

pub(super) fn junction(target: &Path, link: &Path) {
    // Keep the temporary directory out of the shell command. Its name may
    // include spaces, percent signs or command separators.
    let output = Command::new("cmd.exe")
        .args(["/d", "/v:off", "/c", "mklink", "/j"])
        .raw_arg(r#""%ITO_LINK%" "%ITO_TARGET%""#)
        .env("ITO_LINK", link)
        .env("ITO_TARGET", target)
        .output()
        .expect("create junction");
    assert!(output.status.success(), "{output:?}");
}

// The null SID identifies no user. Its write ACE still violates the policy.
pub(super) fn untrust(path: &Path) {
    acl(path, ["/grant", "*S-1-0-0:W"]);
}

pub(super) fn restore(path: &Path) {
    acl(path, ["/remove:g", "*S-1-0-0"]);
}

fn acl(path: &Path, args: [&str; 2]) {
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(args)
        .output()
        .expect("change test permissions");
    assert!(output.status.success(), "{output:?}");
}

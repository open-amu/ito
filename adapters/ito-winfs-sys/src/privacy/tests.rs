//! Exercise foreign grants and malformed replies in memory. Only the
//! protected creation policy is installed on real temporary objects.

use super::{Descriptor, access, check_private, creation::sample, with_private_descriptor};
use std::{
    fs::File,
    io,
    mem::offset_of,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE},
    Security::{ACL, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR_RELATIVE as Header},
    Storage::FileSystem::{
        CreateDirectoryW, DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::MAXIMUM_ALLOWED,
};

// A synthetic user independent of the account running the tests.
const USER: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 42, 0, 0, 0];

fn descriptor(policy: &str) -> Vec<u8> {
    sample(&format!("O:S-1-5-21-42D:P{policy}")).expect("sample policy")
}

#[test]
fn only_the_owner_system_and_builtin_administrators_may_write() {
    let valid = descriptor("(A;;FA;;;S-1-5-21-42)(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;WD)");
    assert!(access::private(&valid, USER));
    assert!(!access::private(
        &valid,
        &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]
    ));
    for right in [
        FILE_WRITE_DATA,
        FILE_APPEND_DATA,
        FILE_WRITE_EA,
        FILE_WRITE_ATTRIBUTES,
        FILE_DELETE_CHILD,
        DELETE,
        WRITE_DAC,
        WRITE_OWNER,
        GENERIC_WRITE,
        GENERIC_ALL,
        MAXIMUM_ALLOWED,
    ] {
        let policy = descriptor(&format!("(A;;FA;;;SY)(A;;0x{right:08x};;;WD)"));
        assert!(!access::private(&policy, USER), "mask {right:#x}");
    }
    assert!(!access::private(
        &descriptor("(A;;FA;;;S-1-5-21-544)"),
        USER
    ));
}

#[test]
fn denied_and_inherit_only_entries_grant_no_current_access_but_inherited_writes_do() {
    assert!(access::private(
        &descriptor("(D;;FA;;;WD)(A;OICIIO;FA;;;WD)"),
        USER
    ));
    assert!(!access::private(&descriptor("(A;ID;FA;;;WD)"), USER));
    assert!(!access::private(
        &descriptor("(D;;FA;;;WD)(A;;FA;;;WD)"),
        USER
    ));
}

#[test]
fn library_children_cannot_inherit_foreign_write_access_from_a_private_directory() {
    let inherited = descriptor("(A;;FA;;;SY)(A;OIIO;FW;;;WD)");
    assert!(access::private(&inherited, USER));
    assert!(!access::private_parent(&inherited, USER));
    for grant in ["(A;OIIO;FA;;;CO)", "(A;CIIO;FW;;;WD)", "(A;OIIO;FR;;;WD)"] {
        assert!(access::private_parent(&descriptor(grant), USER));
    }
    let ordinary = sample("O:S-1-5-21-42D:(A;;FA;;;SY)").expect("unprotected");
    assert!(access::private(&ordinary, USER));
    assert!(!access::protected(&ordinary, USER));
    assert!(access::protected(&descriptor("(A;;FA;;;SY)"), USER));
}

#[test]
fn an_unlabeled_or_medium_object_is_accepted_but_low_integrity_is_refused() {
    for suffix in ["", "S:(ML;;NW;;;ME)", "S:(ML;;NW;;;HI)"] {
        let policy = descriptor(&format!("(A;;FA;;;SY){suffix}"));
        assert!(access::private(&policy, USER));
    }
    assert!(!access::private(
        &descriptor("(A;;FA;;;SY)S:(ML;;NW;;;LW)"),
        USER
    ));
}

#[test]
fn empty_missing_truncated_or_unrecognized_permissions_cannot_grant_private_access() {
    assert!(!access::private(&descriptor(""), USER));
    assert!(!access::private(
        &sample("O:S-1-5-21-42").expect("no DACL"),
        USER
    ));
    let original = descriptor("(A;;FA;;;SY)");
    assert!(access::private(&original, USER));
    for end in 0..original.len() {
        assert!(!access::private(&original[..end], USER));
    }
    let offset = offset_of!(Header, Dacl);
    let acl = u32::from_le_bytes(original[offset..offset + 4].try_into().expect("offset")) as usize;
    let first = acl + size_of::<ACL>();
    for kind in [5, 9, 10, 255] {
        let mut bytes = original.clone();
        bytes[first] = kind;
        assert!(!access::private(&bytes, USER));
    }
    let mut bytes = original;
    bytes[first + 2..first + 4].fill(0);
    assert!(!access::private(&bytes, USER));
    bytes[offset..offset + 4].fill(0);
    assert!(!access::private(&bytes, USER));
}

#[test]
fn private_creation_blocks_parent_inheritance_and_protects_new_children() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("private");
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    with_private_descriptor(|descriptor| {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: The name is terminated. The callback borrows the live
        // descriptor for this synchronous, non-inheritable creation only.
        #[expect(
            unsafe_code,
            reason = "verify initial permissions on a fresh directory"
        )]
        if unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })?;
    let directory = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&path)?;
    check_private(&directory)?;
    // Start with a single DWORD to force an insufficient-buffer retry.
    let policy = Descriptor::read(&directory, 1)?;
    access::check_created_acl(policy.bytes(), &super::user::current()?);
    drop(directory);
    scratch.close()
}

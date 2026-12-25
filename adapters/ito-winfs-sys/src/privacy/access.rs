//! All offsets in a self-relative descriptor stay inside the kernel reply.
//! A malformed or unfamiliar entry must never count as a harmless read.

use std::mem::offset_of;
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, ACL_REVISION_DS, INHERIT_ONLY_ACE,
        OBJECT_INHERIT_ACE, SE_DACL_PRESENT, SE_DACL_PROTECTED, SE_SACL_PRESENT, SE_SELF_RELATIVE,
        SECURITY_DESCRIPTOR_RELATIVE as Descriptor, SECURITY_MANDATORY_LABEL_AUTHORITY,
        SECURITY_MAX_SID_SIZE,
    },
    Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, MAXIMUM_ALLOWED,
        SECURITY_DESCRIPTOR_REVISION, SECURITY_MANDATORY_MEDIUM_RID, SID_REVISION,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    },
};

// FILE_WRITE_DATA and FILE_APPEND_DATA also name the two directory add rights.
const WRITE: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_WRITE
    | GENERIC_ALL
    | MAXIMUM_ALLOWED;

// S-1-5-18 and S-1-5-32-544. Compare complete SIDs, including the count,
// to avoid mistaking a domain account with the same final RID for either.
const SYSTEM: &[u8] = &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
const ADMINS: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];

fn word(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..)?.first_chunk().copied()?,
    ))
}

fn dword(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..)?.first_chunk().copied()?,
    ))
}

pub(super) fn sid(bytes: &[u8]) -> Option<&[u8]> {
    let size = 8 + usize::from(*bytes.get(1)?) * 4;
    if u32::from(bytes[0]) != SID_REVISION || size > SECURITY_MAX_SID_SIZE as usize {
        return None;
    }
    bytes.get(..size)
}

fn component(bytes: &[u8], offset: u32) -> Option<&[u8]> {
    if (offset as usize) < size_of::<Descriptor>() || !offset.is_multiple_of(4) {
        return None;
    }
    bytes.get(offset as usize..)
}

pub(super) fn private(bytes: &[u8], user: &[u8]) -> bool {
    check(bytes, user, false).is_some()
}

pub(super) fn protected(bytes: &[u8], user: &[u8]) -> bool {
    word(bytes, offset_of!(Descriptor, Control)).is_some_and(|flags| flags & SE_DACL_PROTECTED != 0)
        && private(bytes, user)
}

pub(super) fn private_parent(bytes: &[u8], user: &[u8]) -> bool {
    check(bytes, user, true).is_some()
}

fn check(bytes: &[u8], user: &[u8], inherited_files: bool) -> Option<()> {
    let control = word(bytes, offset_of!(Descriptor, Control))?;
    let required = SE_SELF_RELATIVE | SE_DACL_PRESENT;
    if u32::from(bytes[0]) != SECURITY_DESCRIPTOR_REVISION || control & required != required {
        return None;
    }
    let owner = dword(bytes, offset_of!(Descriptor, Owner))?;
    if sid(component(bytes, owner)?)? != user {
        return None;
    }
    let dacl = dword(bytes, offset_of!(Descriptor, Dacl))?;
    let count = entries(
        component(bytes, dacl)?,
        |kind, flags, mask, trustee| match kind {
            ACCESS_DENIED_ACE_TYPE => true,
            ACCESS_ALLOWED_ACE_TYPE => {
                // SQLite creates WAL and shared memory files itself. An
                // inherit-only grant can apply to them even when it grants
                // no rights on the parent. CREATOR OWNER becomes their owner.
                const CREATOR_OWNER: &[u8] = &[1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
                let inherited = flags & OBJECT_INHERIT_ACE != 0;
                let only = flags & INHERIT_ONLY_ACE != 0;
                only && (!inherited_files || !inherited || trustee == CREATOR_OWNER)
                    || mask & WRITE == 0
                    || trustee == user
                    || trustee == SYSTEM
                    || trustee == ADMINS
            }
            _ => false,
        },
    )?;
    if count == 0 {
        return None;
    }
    // Windows assigns medium integrity to an unlabeled object.
    let sacl = dword(bytes, offset_of!(Descriptor, Sacl))?;
    if sacl != 0 {
        if control & SE_SACL_PRESENT == 0 {
            return None;
        }
        entries(component(bytes, sacl)?, |kind, _, _, label| {
            kind == SYSTEM_MANDATORY_LABEL_ACE_TYPE
                && label[2..8] == SECURITY_MANDATORY_LABEL_AUTHORITY.Value
                && label.len() == 12
                && dword(label, 8).is_some_and(|rid| rid >= SECURITY_MANDATORY_MEDIUM_RID as u32)
        })?;
    }
    Some(())
}

fn entries(acl: &[u8], mut accept: impl FnMut(u32, u32, u32, &[u8]) -> bool) -> Option<u16> {
    if !matches!(u32::from(*acl.first()?), ACL_REVISION | ACL_REVISION_DS) {
        return None;
    }
    let size = usize::from(word(acl, offset_of!(ACL, AclSize))?);
    let count = word(acl, offset_of!(ACL, AceCount))?;
    let mut remaining = acl.get(size_of::<ACL>()..size)?;
    for _ in 0..count {
        let length = usize::from(word(remaining, offset_of!(ACE_HEADER, AceSize))?);
        let (ace, tail) = remaining.split_at_checked(length)?;
        // Ordinary allow, deny and mandatory label entries share this layout.
        let mask = dword(ace, offset_of!(ACCESS_ALLOWED_ACE, Mask))?;
        let trustee = ace.get(offset_of!(ACCESS_ALLOWED_ACE, SidStart)..)?;
        if sid(trustee)? != trustee || !accept(u32::from(ace[0]), u32::from(ace[1]), mask, trustee)
        {
            return None;
        }
        remaining = tail;
    }
    Some(count)
}

#[cfg(test)]
pub(super) fn check_created_acl(bytes: &[u8], user: &[u8]) {
    use windows_sys::Win32::{
        Security::{CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE, SE_DACL_PROTECTED},
        Storage::FileSystem::FILE_ALL_ACCESS,
    };

    let control = word(bytes, offset_of!(Descriptor, Control)).expect("descriptor flags");
    assert_ne!(control & SE_DACL_PROTECTED, 0);
    let dacl = dword(bytes, offset_of!(Descriptor, Dacl)).expect("DACL offset");
    let acl = component(bytes, dacl).expect("DACL");
    let mut remaining = vec![user, SYSTEM, ADMINS];
    let count = entries(acl, |kind, flags, mask, trustee| {
        assert_eq!(kind, ACCESS_ALLOWED_ACE_TYPE);
        assert_eq!(flags, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE);
        assert_eq!(mask, FILE_ALL_ACCESS);
        let index = remaining
            .iter()
            .position(|sid| *sid == trustee)
            .expect("trusted principal");
        remaining.swap_remove(index);
        true
    });
    assert_eq!(count, Some(3));
    assert!(remaining.is_empty());
}

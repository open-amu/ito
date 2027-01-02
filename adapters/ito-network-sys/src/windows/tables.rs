//! Each IP Helper call allocates one variable-sized table. A failure to
//! inspect any row must still release the original allocation exactly once.

#[cfg(windows)]
use super::{Address, MIB_IF_ROW2, Route};
#[cfg(windows)]
use std::mem::offset_of;
use std::{io, ptr::NonNull};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::NO_ERROR,
    NetworkManagement::IpHelper::{
        FreeMibTable, GetIfEntry2, GetIpForwardTable2, GetUnicastIpAddressTable,
        MIB_IPFORWARD_TABLE2, MIB_UNICASTIPADDRESS_TABLE,
    },
    Networking::WinSock::AF_UNSPEC,
};

#[cfg(windows)]
fn check(status: u32) -> io::Result<()> {
    if status != NO_ERROR {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "inspect a single interface by index")]
pub(super) fn interface(index: u32) -> io::Result<MIB_IF_ROW2> {
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..Default::default()
    };
    // SAFETY: The caller validated the index. No LUID is selected, and
    // the initialized row is exclusively borrowed until the call returns.
    check(unsafe { GetIfEntry2(&mut row) })?;
    Ok(row)
}

/// Owned only during the synchronous walk. IP Helper chooses the allocation
/// size. Reject tables above the byte or row cap before visiting any row.
struct Table<T, F: FnMut(*mut T)>(NonNull<T>, F);

impl<T, F: FnMut(*mut T)> Drop for Table<T, F> {
    fn drop(&mut self) {
        self.1(self.0.as_ptr());
    }
}

// The pointer must be the unique result of a successful query. T must be
// an IP Helper table with a u32 count followed by rows R at this offset.
#[expect(unsafe_code, reason = "read the variable length C table")]
pub(super) unsafe fn visit<T, R>(
    pointer: *mut T,
    offset: usize,
    release: impl FnMut(*mut T),
    action: impl FnMut(&R) -> io::Result<()>,
) -> io::Result<()> {
    let table = Table(
        NonNull::new(pointer).ok_or(io::ErrorKind::InvalidData)?,
        release,
    );
    // SAFETY: Both callers pass a table whose first field is NumEntries.
    // Avoid referencing a full T because its placeholder row may not exist.
    let entries = unsafe { table.0.cast::<u32>().read() };
    let length = super::count::<R>(entries, offset)?;
    if length == 0 {
        return Ok(());
    }
    // SAFETY: IP Helper guarantees NumEntries contiguous initialized rows
    // at the C layout's aligned offset. Table outlives this bounded slice.
    let rows = unsafe {
        let start = table.0.as_ptr().byte_add(offset).cast::<R>();
        std::slice::from_raw_parts(start, length)
    };
    rows.iter().try_for_each(action)
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "obtain the unicast address table")]
pub(super) fn addresses(action: impl FnMut(&Address) -> io::Result<()>) -> io::Result<()> {
    let mut table = std::ptr::null_mut();
    // SAFETY: The output is a live exclusive pointer slot. Success gives
    // visit sole ownership of the unicast rows until FreeMibTable.
    unsafe {
        check(GetUnicastIpAddressTable(AF_UNSPEC, &mut table))?;
        visit(
            table,
            offset_of!(MIB_UNICASTIPADDRESS_TABLE, Table),
            |ptr| FreeMibTable(ptr.cast()),
            action,
        )
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "obtain all default routes including on-link ones"
)]
pub(super) fn routes(action: impl FnMut(&Route) -> io::Result<()>) -> io::Result<()> {
    let mut table = std::ptr::null_mut();
    // SAFETY: The output is a live exclusive pointer slot. Success gives
    // visit sole ownership of the forwarding rows until FreeMibTable.
    unsafe {
        check(GetIpForwardTable2(AF_UNSPEC, &mut table))?;
        visit(
            table,
            offset_of!(MIB_IPFORWARD_TABLE2, Table),
            |ptr| FreeMibTable(ptr.cast()),
            action,
        )
    }
}

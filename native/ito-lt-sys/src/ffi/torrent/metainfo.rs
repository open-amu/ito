//! Inspect canonical envelopes without reserving a worker or lending any
//! filename, tracker or borrowed buffer back to Rust.

use super::{File, NativeError, limit, status};

#[derive(Default)]
#[repr(C)]
pub(crate) struct Metainfo {
    pub(crate) piece_length: u32,
    pub(crate) file_count: u32,
    pub(crate) v1: [u8; 20],
    pub(crate) v2: [u8; 32],
    pub(crate) has_required_piece_layers: u32,
}

const _: () = {
    assert!(size_of::<Metainfo>() == 64);
    assert!(core::mem::offset_of!(Metainfo, v1) == 8);
    assert!(core::mem::offset_of!(Metainfo, v2) == 28);
    assert!(core::mem::offset_of!(Metainfo, has_required_piece_layers) == 60);
};

// SAFETY: Integer records mirror ito_lt.h. No pointer escapes this call,
// and the bridge translates every exception into a failure status.
unsafe extern "C" {
    fn ito_lt_torrent_inspect_metainfo(
        meta: *const u8,
        length: u32,
        output: *mut Metainfo,
        files: *mut File,
        capacity: u32,
    ) -> u32;
}

pub(crate) fn inspect_metainfo(input: &[u8], files: &mut [File]) -> Result<Metainfo, NativeError> {
    super::check_abi()?;
    let length = limit(input.len(), 4 << 20)?;
    let capacity = limit(files.len(), super::MAX_FILES)?;
    if !crate::validate_metainfo(input) {
        return Err(NativeError::Invalid);
    }
    let mut output = Metainfo::default();
    // SAFETY: Both sizes are exact, in bytes and slots respectively.
    // Exclusive borrows guarantee aligned, disjoint outputs through the copy.
    status(unsafe {
        ito_lt_torrent_inspect_metainfo(
            input.as_ptr(),
            length,
            &mut output,
            files.as_mut_ptr(),
            capacity,
        )
    })?;
    Ok(output)
}

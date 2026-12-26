//! Check the space used by the data stream, independently of its logical
//! length or the sparse attribute reported by directory enumeration.

use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_SPARSE_FILE, FILE_COMPRESSION_INFO, FileCompressionInfo,
    GetFileInformationByHandleEx,
};

use super::*;

#[test]
fn a_far_write_allocates_only_a_small_part_of_the_stream() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let file = create_sparse_child(&parent, "payload".as_ref())?;
    assert_ne!(attributes(&file)? & FILE_ATTRIBUTE_SPARSE_FILE, 0);
    let offset = 3_u64 << 30;
    let data = [0xa5; 16384];
    assert_eq!(file.seek_write(&data, offset)?, data.len());
    file.sync_all()?;
    assert_eq!(file.metadata()?.len(), offset + data.len() as u64);

    let mut info = FILE_COMPRESSION_INFO::default();
    // SAFETY: The live handle and aligned FileCompressionInfo output
    // remain valid throughout this synchronous query.
    #[expect(unsafe_code, reason = "query NTFS storage including sparse allocation")]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileCompressionInfo,
            (&raw mut info).cast(),
            size_of::<FILE_COMPRESSION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // Allow one full allocation unit on NTFS volumes with 2 MiB clusters.
    assert!((1..=2 * 1024 * 1024).contains(&info.CompressedFileSize));
    drop((file, parent));
    scratch.close()
}

#[test]
fn sparse_creation_cannot_convert_an_existing_regular_file() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let name = OsStr::new("existing");
    let mut file = child(&parent, name, Kind::CreateFile)?;
    file.write_all(b"keep")?;
    assert_eq!(
        create_sparse_child(&parent, name)
            .expect_err("collision")
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(attributes(&file)? & FILE_ATTRIBUTE_SPARSE_FILE, 0);
    assert_eq!(fs::read(scratch.path().join(name))?, b"keep");
    drop((file, parent));
    scratch.close()
}

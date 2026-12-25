//! Publish a synced backup within one verified directory. Windows must
//! neither replace a winner nor fall back to a cross-volume copy.

use std::{
    io,
    path::{Component, Path, Prefix},
};

use windows_sys::Win32::{
    Foundation::ERROR_FILENAME_EXCED_RANGE,
    Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
};

const MAX_UNITS: usize = 259;
const VERBATIM: &str = r"\\?\";
const BUFFER: usize = MAX_UNITS + VERBATIM.len() + 1;

/// Check an absolute disk file name before passing it to the SQLite VFS.
/// This only checks spelling. The caller must verify the volume and pin
/// each ancestor independently before opening or publishing a database.
pub fn check_path(path: &Path) -> io::Result<()> {
    // SAFETY: Only the borrowed spelling is inspected. No path is resolved.
    checked(path).map(|_| ())
}

/// Publish a backup without replacing an existing file. Keep the private
/// parent pinned, sync the source before calling, and flush the directory
/// after success. Inspect an uncertain result before retrying.
pub fn move_write_through(source: &Path, destination: &Path) -> io::Result<()> {
    let from = terminated(source)?;
    let to = terminated(destination)?;
    let source_name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let target_name = destination.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    if source.parent().map(Path::as_os_str) != destination.parent().map(Path::as_os_str)
        || source_name.eq_ignore_ascii_case(target_name)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: Both bounded UTF-16 buffers have a trailing zero and no
    // embedded zero. MoveFileExW is synchronous and retains neither pointer.
    #[expect(unsafe_code, reason = "publish with write-through and no replacement")]
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn terminated(path: &Path) -> io::Result<[u16; BUFFER]> {
    let path = checked(path)?;
    let mut units = [0; BUFFER];
    for (slot, unit) in units[..BUFFER - 1].iter_mut().zip(path.encode_utf16()) {
        *slot = unit;
    }
    Ok(units)
}

fn checked(path: &Path) -> io::Result<&str> {
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let raw = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let visible = match prefix.kind() {
        Prefix::Disk(_) => raw,
        Prefix::VerbatimDisk(_) if !raw.contains('/') => raw
            .strip_prefix(VERBATIM)
            .ok_or(io::ErrorKind::InvalidInput)?,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    if visible.encode_utf16().take(MAX_UNITS + 1).count() > MAX_UNITS {
        return Err(io::Error::from_raw_os_error(
            ERROR_FILENAME_EXCED_RANGE as i32,
        ));
    }
    // Inspect the original components after the drive and root separator.
    // Path::components can discard dots, repeated separators and a final slash.
    let tail = visible.get(3..).ok_or(io::ErrorKind::InvalidInput)?;
    for part in tail.split(['\\', '/']) {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.contains([':', '*', '?', '"', '<', '>', '|'])
            || part.chars().any(char::is_control)
            || device(part)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if part.encode_utf16().count() > 255 {
            return Err(io::Error::from_raw_os_error(
                ERROR_FILENAME_EXCED_RANGE as i32,
            ));
        }
    }
    Ok(raw)
}

// DOS device names also apply before extensions and include superscript digits.
fn device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default().trim_end();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return true;
    }
    let Some((prefix, digit)) = stem.split_at_checked(3) else {
        return false;
    };
    (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && matches!(
            digit,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
}

#[cfg(test)]
mod tests;

//! The same development shell must supply cl, the SDK and the release
//! DLL runtime. A Windows Store alias is not a build interpreter.

use std::{env, io, path::PathBuf};

pub(super) fn python() -> io::Result<PathBuf> {
    let python = PathBuf::from(env::var_os("PYTHON3").unwrap_or_default());
    if !python.is_absolute() || !python.is_file() {
        return Err(io::Error::other(
            "set PYTHON3 to an absolute interpreter path",
        ));
    }
    if env::var("CARGO_CFG_TARGET_FEATURE")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "crt-static")
    {
        return Err(io::Error::other("the MSVC bridge requires the dynamic CRT"));
    }
    let present = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
    let path = env::var_os("PATH").unwrap_or_default();
    if !present("INCLUDE")
        || !present("LIB")
        || !env::split_paths(&path).any(|dir| dir.join("cl.exe").is_file())
    {
        return Err(io::Error::other(
            "use an x64 MSVC developer shell with cl.exe, INCLUDE and LIB",
        ));
    }
    Ok(python)
}

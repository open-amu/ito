//! Choose one file backend at compile time. Callers specify intent, never OS flags.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::*;

pub(crate) enum OpenMode {
    Read,
    Append,
    Positioned,
}

pub(crate) enum LeaseMode {
    Shared,
    Exclusive,
}

pub(crate) enum StampKind {
    Root,
    Artifact,
}

//! Real file custody after a supervised crash requires independent volume evidence.

mod barrier;
pub use barrier::*;

/// Whether a managed writer in the default temporary directory can leave
/// process exit evidence. Probe the directory independently so that a
/// missing stamp cannot make the positive handoff cases vacuously pass.
pub fn temp_exit_proof() -> bool {
    if !ito_sqlite::ProcessLock::is_supported() {
        return false;
    }
    #[cfg(windows)]
    let parent = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(std::env::temp_dir())
            .expect("test volume")
    };
    #[cfg(not(windows))]
    let parent = std::fs::File::open(std::env::temp_dir()).expect("test volume");
    match ito_volume_sys::volume_id(&parent) {
        Ok(_) => true,
        #[cfg(not(windows))]
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => false,
        Err(error) => panic!("volume identity lookup failed: {error}"),
    }
}

/// Recapture a registered root after its previous host was killed.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn register_after_kill(
    path: &std::path::Path,
    profile: ito_ports::store::ProfileId,
) -> ito_fs::Root {
    retry_busy(
        || ito_fs::Root::register(path, profile),
        |error| *error == ito_ports::store::StoreFailure::Busy,
    )
    .expect("recapture root after forced exit")
}

/// Verify exclusive access to a killed native writer's entire file group.
#[cfg(feature = "native")]
pub fn drain_after_kill(root: &ito_fs::Root, group: &ito_ports::files::Manifest) {
    use ito_ports::{files::FileRoot, store::StoreFailure};

    retry_busy(|| root.drain(group), |error| *error == StoreFailure::Busy)
        .expect("group unlocked after forced exit")
        .close();
}

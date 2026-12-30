//! Exercise the old handles after a real detach. Never reopen the old names
//! for the three write attempts, even if the drive letter is unchanged.

use super::*;
use ito_ports::acceptance::PrincipalId;
use ito_winfs_sys::open::{Kind, child};
use std::os::windows::fs::{FileExt, OpenOptionsExt};

fn refused(operation: &str, failed: bool) {
    if !failed {
        println!("STALE WRITE SUCCEEDED");
        io::stdout().flush().expect("failure frame");
        panic!("stale {operation} write accepted");
    }
    eprintln!("stale {operation} write refused");
}

pub(super) fn detach(
    dir: &Path,
    host: &Host,
    mut writer: ito_fs::WriteHandle,
    task: ito_domain::TaskId,
) -> ! {
    const DIRECTORY: u32 = 0x0200_0000 | 0x0020_0000;
    let group = host.store.manifest(host.history, task).expect("file claim");
    writer.write_all(0, b"before").expect("initial payload");
    writer.flush().expect("durable payload");
    let folder = File::options()
        .read(true)
        .custom_flags(DIRECTORY)
        .open(dir)
        .expect("pin profile directory");
    child(&folder, OsStr::new("before"), Kind::CreateFile)
        .expect("control create")
        .sync_all()
        .expect("control flush");
    let file = File::options()
        .write(true)
        .read(true)
        .open(dir.join("files").join(group.name()).join("data/payload"))
        .expect("pin payload");
    assert_eq!(file.seek_write(b"before", 0).expect("control write"), 6);
    file.sync_all().expect("flush control");
    let principal = PrincipalId::new(2).expect("test principal");
    let scope = host
        .store
        .authorize(principal)
        .expect("control transaction");
    assert_eq!(scope.authorization.get(), 1);
    println!("BOUND");
    io::stdout().flush().expect("ready");
    let mut gate = [0];
    io::stdin()
        .read_exact(&mut gate)
        .expect("verified reattachment");
    assert_eq!(gate, [b'R']);

    // A managed append can reject a stale pin before reaching WriteFile.
    // Also issue a direct write through a pre-detach handle to the same file.
    refused("payload", file.seek_write(b"after!", 0).is_err());
    refused(
        "managed append",
        writer.write_all(0, b"unexpected").is_err(),
    );
    refused(
        "relative create",
        child(&folder, OsStr::new("after"), Kind::CreateFile).is_err(),
    );
    let transaction = host.store.authorize(principal);
    refused("SQLite", transaction.is_err());
    assert!(
        matches!(
            transaction,
            Err(StoreError::Database(_) | StoreError::Commit(_) | StoreError::Io(_))
        ),
        "{transaction:?}"
    );
    println!("STALE WRITES REFUSED");
    io::stdout().flush().expect("write results");
    let _ = io::stdin().read_exact(&mut gate);
    println!("UNEXPECTED RETURN");
    io::stdout().flush().expect("unexpected return");
    panic!("expected termination");
}

pub(super) fn check_busy(dir: &Path, before: &[u8]) {
    let database = dir.join("tasks.db");
    let backup = dir.join("absent.bak");
    let record = dir.join("tasks.db.ito-life");
    File::open(dir.join("tasks.db.ito-lock"))
        .expect("profile lock")
        .try_lock()
        .expect("no retained profile lock");
    assert_eq!(fs::read(&record).expect("after both opens"), before);
    assert!(matches!(
        ProcessLock::restore(&database, &backup, None, SystemClock),
        Err(StoreError::Busy)
    ));
    assert_eq!(fs::read(&record).expect("after managed restore"), before);
    assert!(matches!(
        SqliteStore::restore(&database, &backup, None, SystemClock),
        Err(StoreError::Busy)
    ));
}

pub(super) fn check_contents(dir: &Path, group: &str) {
    // A failed COMMIT can have an unknown outcome. Read back the durable
    // version before accepting the old connection's error as a refusal.
    let database = rusqlite::Connection::open_with_flags(
        dir.join("tasks.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("independent readback");
    let version: i64 = database
        .query_row(
            "SELECT authorization FROM principals WHERE principal_id=2",
            [],
            |row| row.get(0),
        )
        .expect("pre-detach authorization");
    assert_eq!(version, 1, "STALE WRITE SUCCEEDED");
    assert!(dir.join("before").try_exists().expect("control file"));
    assert!(!dir.join("after").try_exists().expect("refused file"));
    assert_eq!(
        fs::read(dir.join("files").join(group).join("data/payload")).expect("original payload"),
        b"before"
    );
}

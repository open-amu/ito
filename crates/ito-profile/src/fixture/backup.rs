//! A separate file lock holds the actual backup between sync and publication.
//! Release on unwind too, so a blocked regression cannot strand the test.

use super::{ManagedProfile, eventually};
use std::{fs::File, path::Path, sync::mpsc, thread, time::Duration};

pub(crate) fn during(host: &ManagedProfile, path: &Path, check: impl FnOnce() + Send) {
    thread::scope(|threads| {
        let gate = File::create_new(path.with_extension("gate")).expect("private gate");
        gate.lock().expect("hold publication");
        let copy = thread::Builder::new()
            .name("ito-test-staged-backup".into())
            .spawn_scoped(threads, || host.backup(path))
            .expect("start backup");
        eventually(|| path.with_extension("ready").exists() || copy.is_finished());
        assert!(!copy.is_finished(), "backup must be waiting to publish");
        assert!(!path.exists());

        let (done, finished) = mpsc::sync_channel(1);
        threads.spawn(move || {
            check();
            let _ = done.send(());
        });
        // The watchdog only detects a deadlock. The gate controls the order.
        finished
            .recv_timeout(Duration::from_secs(10))
            .expect("ordinary work must finish before publication");
        assert!(!copy.is_finished());
        assert!(!path.exists());
        drop(gate);
        copy.join().expect("backup thread").expect("publish");
        assert!(path.is_file());
    });
}

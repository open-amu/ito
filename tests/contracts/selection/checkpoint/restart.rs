//! A restart must retire the original writer before the replacement can
//! acquire the same files and confirm inherited priorities under pause.

use super::*;
use ito_ports::{checkpoint::Checkpoint, session::DriverSession};

fn selected() -> Selection {
    let manifest_id = ManifestId::new(71).expect("manifest");
    let payload = |n, bytes| LayoutEntry::Payload {
        file_id: file(n),
        bytes,
    };
    let manifest = FileManifest::new(
        manifest_id,
        4,
        &[
            payload(5, 6), // unselected prefix into piece 1
            payload(7, 3), // pieces 1 and 2
            payload(6, 1), // shares piece 2
            payload(8, 2),
            LayoutEntry::Padding { bytes: 4 },
            payload(9, 4),
            payload(10, 0), // an empty member grants no piece
            payload(11, 4),
            payload(2, 1), // short final piece 6
        ],
    )
    .expect("layout");
    Selection::new(
        &manifest,
        manifest_id,
        &[file(7), file(6), file(10), file(2)],
    )
    .expect("selected files")
}

pub(super) fn prepared() -> (Trial, Checkpoint) {
    let mut trial = Trial::new();
    let files = selected();
    verify_selection(
        &trial.host,
        &trial.root,
        &trial.driver,
        trial.request(2),
        trial.input(files.clone()),
        Ok,
    );
    pause(&trial);
    let host = &trial.host;
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let old = Picker::source(&trial, &files);
    let saved = host
        .checkpoints(&old)
        .capture(trial.binding)
        .expect("prior sample");
    assert_eq!(saved.stats().downloaded_bytes(), 5);
    let session = Session {
        epoch: InstanceEpoch::new(host.session.epoch.get() + 1).expect("new session"),
        ..host.session
    };
    trial.driver = Driver::with_writer(session, BindingId::new(10).expect("replacement writer"));
    (trial, saved)
}

pub(super) fn handoff(trial: &Trial, picker: &Picker<'_>) -> Binding {
    let host = &trial.host;
    let before = trial.snapshot();
    let session = picker.session();
    let task = before.execution().task;
    let attempt = host
        .checkpoints(picker)
        .restart(task, session, &trial.root)
        .expect("new writer");
    let fresh = trial.snapshot().writers().bindings().next().expect("bound");
    assert_eq!(fresh.attempt, attempt);
    assert_ne!(fresh.id, trial.binding.id);
    assert_eq!(attempt.execution.session, picker.session());
    assert_eq!(trial.snapshot().control_version(), before.control_version());
    assert_eq!(picker.grants.get(), 1);
    let controls = host.controls(&trial.driver);
    assert_eq!(controls.drive(fresh), Ok(Progress::Applied));
    assert_eq!(
        controls.drive_selection(fresh, &trial.root),
        Ok(Progress::Applied)
    );
    fresh
}

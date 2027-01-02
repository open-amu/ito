//! Only the original stage can discard its unfinished copy.
//! An interruption or different occupant grants no right to unlink.

use super::*;

#[test]
fn only_an_explicit_cancel_of_the_unfinished_attempt_can_free_its_target() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let mut partial = target.stage(token()).expect("stage");
    partial.append(b"partial").expect("prefix");
    let reserved = scratch.staged();
    partial.cancel().expect("cancel");
    assert!(!reserved.exists());
    assert_eq!(
        fs::read_dir(scratch.0.join("out")).expect("clean").count(),
        0
    );
    let reopened = scratch.target();
    let mut next = reopened
        .stage(ExportTarget::new_token().expect("next"))
        .expect("retry");
    assert_eq!(scratch.staged(), reserved);
    next.append(COPY).expect("bytes");
    let proof = next.finish().expect("potentially committed preparation");
    drop(reopened);
    assert!(target.stage(token()).is_err());
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    target
        .publish(&proof, || Ok(()), || Ok(()))
        .expect("original proof still works");
    assert_eq!(fs::read(scratch.path()).expect("unchanged"), COPY);
}

#[test]
fn cancelling_without_bytes_preserves_a_late_destination() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let stage = target.stage(token()).expect("stage");
    let temporary = scratch.staged();
    fs::write(scratch.path(), b"untouched").expect("other occupant");
    stage.cancel().expect("cleanup");
    assert!(!temporary.exists());
    assert_eq!(
        fs::read(scratch.path()).expect("other occupant"),
        b"untouched"
    );
}

#[cfg(unix)]
#[test]
fn cancelling_cannot_unlink_a_replaced_or_multiply_linked_stage() {
    for alias in [true, false] {
        let scratch = Scratch::new();
        let target = scratch.target();
        let mut stage = target.stage(token()).expect("stage");
        stage.append(COPY).expect("bytes");
        let temporary = scratch.staged();
        let original = scratch.0.join("original");
        if alias {
            fs::hard_link(&temporary, &original).expect("link");
        } else {
            fs::rename(&temporary, &original).expect("move original");
            fs::write(&temporary, COPY).expect("same bytes");
        }
        assert!(stage.cancel().is_err());
        assert_eq!(fs::read(temporary).expect("occupied"), COPY);
        assert_eq!(fs::read(original).expect("original"), COPY);
        assert!(!scratch.path().exists());
    }
}

#[cfg(unix)]
#[test]
fn a_stranded_cancellation_cannot_accumulate_more_siblings() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let mut stage = target.stage(token()).expect("stage");
    stage.append(COPY).expect("prefix");
    let staged = scratch.staged();
    let name = staged
        .file_name()
        .expect("name")
        .to_str()
        .expect("portable");
    let cancellation = staged.with_file_name(name.replace(".ito-export-", ".ito-cancel-"));
    assert_ne!(staged, cancellation);
    fs::rename(staged, &cancellation).expect("after isolation");
    drop(stage);
    for _ in 0..3 {
        let token = ExportTarget::new_token().expect("fresh attempt");
        assert_eq!(
            scratch.target().stage(token).err(),
            Some(StoreFailure::RequestConflict)
        );
    }
    assert_eq!(fs::read(cancellation).expect("preserved"), COPY);
    assert_eq!(
        fs::read_dir(scratch.0.join("out"))
            .expect("one slot")
            .count(),
        1
    );
}

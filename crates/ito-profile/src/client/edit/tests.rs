//! Invalid or stale positions must fail before key acquisition and
//! selection-relative ranks are never torrent slot numbers.

mod interruption;

use super::*;
use crate::{AddOptions, FileChoice, Torrent, fixture};
use std::num::NonZeroU16;

#[test]
fn only_an_observed_initial_tracker_can_be_replaced_or_removed() {
    let (url, version) = ("opaque".to_owned(), Some(ControlVersion::INITIAL));
    for slot in [
        TrackerSlot::Initial(NonZeroU16::MIN),
        TrackerSlot::Metadata(NonZeroU16::MIN),
    ] {
        for edit in [
            TaskEdit::ReplaceTracker {
                slot,
                url: url.clone(),
            },
            TaskEdit::RemoveTracker { slot },
        ] {
            assert!(!format!("{edit:?}").contains(&url));
            assert!(matches!(
                edit.tracker(None),
                Err(ProfileError::Storage(StoreFailure::InvalidPlan))
            ));
            match slot {
                TrackerSlot::Initial(_) => assert!(edit.tracker(version).expect("valid").is_some()),
                TrackerSlot::Metadata(_) => assert!(matches!(
                    edit.tracker(version),
                    Err(ProfileError::Storage(StoreFailure::InvalidPlan))
                )),
            }
        }
    }
    let add = TaskEdit::AddTracker { url: url.clone() };
    assert!(!format!("{add:?}").contains(&url));
    assert!(matches!(
        add.tracker(None),
        Ok(Some(TrackerEdit::Add("opaque")))
    ));
}

#[test]
fn preferences_are_canonical_even_before_dispatch() {
    let (_temp, app, _) = fixture::unscheduled();
    let torrent = Torrent::parse(fixture::TORRENT).expect("two files");
    let first = FileId::new(1).expect("first");
    let last = FileId::new(2).expect("last");
    let id = app
        .add(
            fixture::host_id(),
            &torrent,
            AddOptions::new(FileChoice::Only(vec![last])).paused(),
        )
        .expect("paused")
        .task;
    let task = app.task(id).expect("authorized");
    let before = fixture::next_window(&app);
    let choice = app.preferred(&task, &[last]).expect("preference");
    let TaskSetting::Files {
        execution,
        selection,
        first: bits,
    } = choice
    else {
        panic!("wrong kind")
    };
    assert_eq!(execution, task.execution().id);
    assert_eq!(selection, task.selection().expect("pending").key());
    assert_eq!(bits.bytes()[0], 1);
    assert_eq!(
        app.preferred(&task, &[first]),
        Err(StoreFailure::InvalidPlan.into())
    );
    assert_eq!(
        app.preferred(&task, &[last, last]),
        Err(StoreFailure::InvalidPlan.into())
    );
    assert_eq!(
        app.preferred(&task, &[last; ito_ports::files::MAX_TARGETS + 1]),
        Err(StoreFailure::OutOfRange.into())
    );
    assert_eq!(app.task(id), Ok(task));
    assert_eq!(fixture::window(&app), before);
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

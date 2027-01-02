//! A queue edit names its exact anchor without acquiring another task's
//! authority. The transaction still checks both owners and current places.

use ito_domain::{DomainError, SharingGoal, SharingPolicy, TaskId, TaskLimits};
use ito_ports::{
    acceptance::{QueueMove, TaskSetting},
    sharing::SharingIntent,
};

#[test]
fn moving_before_oneself_is_never_an_accepted_change() {
    let task = TaskId::new(1).expect("owner");
    let other = TaskId::new(2).expect("anchor");
    for position in [QueueMove::Front, QueueMove::Back, QueueMove::Before(other)] {
        let setting = TaskSetting::Queue(position);
        assert_eq!(setting.check(task), Ok(()));
    }
    assert_eq!(
        TaskSetting::Queue(QueueMove::Before(task)).check(task),
        Err(DomainError::TaskMismatch)
    );
}

#[test]
fn independent_caps_cannot_confer_an_upload_policy() {
    let task = TaskId::new(1).expect("owner");
    for caps in [
        TaskLimits::default(),
        TaskLimits::new(None, Some(1024), Some(100)).expect("rates"),
    ] {
        assert_eq!(TaskSetting::Limits(caps).check(task), Ok(()));
    }
    let seed = SharingIntent::new(&SharingPolicy::Seed(SharingGoal::CONTINUOUS));
    assert_eq!(
        TaskSetting::Sharing(seed).check(task),
        Err(DomainError::InvalidSharingGoal)
    );
}

#[test]
fn preferred_files_are_a_canonical_subset_and_do_not_replace_the_selection() {
    use ito_domain::FileId;
    use ito_ports::{files::FilePreference, store::StoreFailure};
    const PREVIOUS: usize = 256;
    let all: Vec<_> = (1..=PREVIOUS as u64 + 1)
        .map(|n| FileId::new(n * 3).expect("file"))
        .collect();
    let selected = &all[..PREVIOUS];
    let first = [
        selected[0],
        selected[7],
        selected[8],
        selected[PREVIOUS - 1],
    ];
    let mut reversed = first;
    reversed.reverse();
    let order = FilePreference::new(selected, &reversed).expect("priority");
    assert_eq!(FilePreference::new(selected, &first), Ok(order.clone()));
    assert_eq!(order.files(selected).expect("subset"), first);
    assert_eq!(FilePreference::from_bytes(order.bytes()), order);
    assert_eq!(
        FilePreference::new(selected, &[]),
        Ok(FilePreference::default())
    );
    assert_eq!(
        FilePreference::new(selected, &[first[0], first[0]]),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        FilePreference::new(selected, &all[PREVIOUS..]),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        FilePreference::new(&reversed, &[]),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        FilePreference::new(&all, &[]),
        Ok(FilePreference::default())
    );
    assert_eq!(
        order.files(&selected[..PREVIOUS - 1]),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        FilePreference::new(selected, selected)
            .expect("all")
            .files(selected)
            .expect("decode"),
        selected
    );
}

#[test]
fn removing_the_final_tracker_is_explicit_and_the_receipt_keeps_no_plaintext() {
    use ito_ports::sources::TrackerBatch;
    let empty = TrackerBatch::new(0, [0; 32]).expect("cleared");
    assert_eq!(TrackerBatch::new(0, [1; 32]), None);
    assert_eq!(TrackerBatch::new(129, [2; 32]), None);
    let full = TrackerBatch::new(128, [91; 32]).expect("full");
    assert_ne!(empty, full);
    assert_eq!(empty.count(), 0);
    assert_eq!(full.tag(), &[91; 32]);
    assert!(!format!("{:?}", TaskSetting::Trackers(full)).contains("91"));
}

#[test]
fn a_selection_or_tracker_header_alone_is_incomplete_even_when_clearing() {
    use ito_domain::{
        ControlVersion, Download, ExecutionId, ManifestId, OutputId, RequestId, SelectionKey,
        SelectionVersion, SourceId,
    };
    use ito_ports::{
        acceptance::{Command, ConfigureTask, Create, Pause, Recheck, Remove, Resume, Select},
        sources::TrackerBatch,
    };
    let request = RequestId::new(2).expect("command");
    let task = TaskId::new(1).expect("owner");
    let expected = ControlVersion::INITIAL;
    let edit = |setting| {
        Command::ConfigureTask(ConfigureTask {
            request,
            task,
            expected,
            setting,
        })
    };
    let select = Command::Select(Select {
        request,
        task,
        expected,
    });
    assert!(select.requires_attachment());
    for batch in [
        TrackerBatch::of(None),
        TrackerBatch::new(1, [1; 32]).expect("replacement"),
    ] {
        assert!(edit(TaskSetting::Trackers(batch)).requires_attachment());
    }
    for command in [
        Command::Create(Create {
            request,
            download: Download {
                source: SourceId::new(3).expect("source"),
                output: OutputId::new(4).expect("output"),
            },
        }),
        Command::Pause(Pause {
            request,
            task,
            expected,
        }),
        Command::Resume(Resume {
            request,
            task,
            expected,
        }),
        Command::Remove(Remove {
            request,
            task,
            expected,
        }),
        Command::Recheck(Recheck {
            request,
            task,
            expected,
        }),
        edit(TaskSetting::Queue(QueueMove::Front)),
        edit(TaskSetting::Limits(Default::default())),
        edit(TaskSetting::Sharing(Default::default())),
        edit(TaskSetting::Files {
            execution: ExecutionId::new(5).expect("writer"),
            selection: SelectionKey {
                manifest_id: ManifestId::new(6).expect("manifest"),
                selection_version: SelectionVersion::INITIAL,
            },
            first: Default::default(),
        }),
    ] {
        assert!(!command.requires_attachment(), "{command:?}");
    }
}

#[test]
fn the_preference_round_trips_the_end_of_a_large_selection() {
    use ito_domain::FileId;
    use ito_ports::files::FilePreference;
    for count in [257, 2000, 8192, 8193, 100000] {
        let selected: Vec<_> = (1..=count).map(|n| FileId::new(n).expect("id")).collect();
        let first = [selected[0], selected[selected.len() - 1]];
        let order = FilePreference::new(&selected, &first).expect("both pages");
        assert_eq!(order.bytes().len(), selected.len().div_ceil(8));
        assert_eq!(
            FilePreference::from_bytes(order.bytes()).files(&selected),
            Ok(first.to_vec())
        );
        assert!(order.files(&selected[..selected.len() - 1]).is_err());
        let mut extended = order.bytes().to_vec();
        extended.push(0);
        assert!(
            FilePreference::from_bytes(&extended)
                .files(&selected)
                .is_err()
        );
        assert!(
            FilePreference::from_bytes([0; 31])
                .files(&selected)
                .is_err()
        );
    }
}

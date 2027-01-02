//! Admission and replay compare the entire canonical policy. Stored host
//! policies can describe more phases than a managed command can request.

use ito_domain::{
    FileId, FileManifest, LayoutEntry, ManifestId,
    SharingCondition::*,
    SharingGoal,
    SharingPolicy::{self, Always, Disabled, DuringDownload, Seed},
    Start,
};
use ito_ports::{
    acceptance::HostTaskId,
    files::{InitialSelection, SelectionInput},
    sharing::SharingIntent,
    sources::{ContentId, FileName, MetainfoBytes, MetainfoLayout, SourceError, TorrentNames},
    store::StoreFailure,
};

#[test]
fn all_policy_and_goal_forms_round_trip_with_their_original_byte_order() {
    let terms = [
        Ratio {
            uploaded: 6,
            downloaded: 4,
        },
        ActiveMillis(257),
        UploadedBytes(u64::MAX),
        WantedComplete,
    ];
    assert_eq!(size_of::<SharingIntent>(), 35);
    assert_eq!(SharingIntent::default().bytes(), [0; 35]);
    assert_eq!(SharingIntent::default().policy(), Disabled);
    assert_eq!(
        SharingIntent::from_bytes([0; 35]),
        Ok(SharingIntent::default())
    );
    for (rule, goal) in [
        (1, SharingGoal::MANUAL_STOP),
        (2, SharingGoal::CONTINUOUS),
        (3, SharingGoal::any(&terms).expect("any")),
        (4, SharingGoal::all(&terms).expect("all")),
    ] {
        for (phase, policy) in [
            (1, DuringDownload(goal.clone())),
            (2, Seed(goal.clone())),
            (3, Always(goal.clone())),
        ] {
            let mut raw = [0; 35];
            raw[0] = phase;
            raw[1] = rule;
            if rule >= 3 {
                raw[2] = 1;
                raw[3..11].fill(255);
                raw[17..19].fill(1);
                raw[26] = 3;
                raw[34] = 2;
            }
            let intent = SharingIntent::new(&policy);
            assert_eq!(intent.bytes(), raw);
            assert_eq!(intent.policy(), policy);
            assert_eq!(intent.managed(), phase == 1);
            assert_eq!(SharingIntent::from_bytes(raw), Ok(intent));
        }
    }
}

#[test]
fn every_nonempty_threshold_subset_preserves_its_rule_and_limits_in_both_directions() {
    for (uploaded, downloaded) in [
        (1, 1),
        (1, u64::MAX),
        (u64::MAX, 1),
        (u64::MAX, u64::MAX - 1),
    ] {
        let operands = [
            Ratio {
                uploaded,
                downloaded,
            },
            ActiveMillis(downloaded),
            UploadedBytes(uploaded),
            WantedComplete,
        ];
        for mask in 1..16 {
            let terms: Vec<_> = operands
                .iter()
                .enumerate()
                .filter_map(|(i, term)| (mask & (1 << i) != 0).then_some(*term))
                .collect();
            for goal in [
                SharingGoal::any(&terms).expect("any"),
                SharingGoal::all(&terms).expect("all"),
            ] {
                for policy in [
                    DuringDownload(goal.clone()),
                    Seed(goal.clone()),
                    Always(goal.clone()),
                ] {
                    let intent = SharingIntent::new(&policy);
                    assert_eq!(intent.policy(), policy);
                    let restored = SharingIntent::from_bytes(intent.bytes()).expect("canonical");
                    assert_eq!(restored, intent);
                    assert_eq!(restored.policy(), policy);
                }
            }
        }
    }
}

#[test]
fn malformed_or_ambiguous_goals_cannot_enter_a_replay_key() {
    for (phase, rule, wanted, up, down) in [
        (0, 1, 0, 0, 0),
        (4, 2, 0, 0, 0),
        (1, 0, 0, 0, 0),
        (1, 5, 0, 0, 0),
        (1, 3, 2, 1, 1),
        (1, 3, 0, 0, 0),
        (1, 4, 0, 0, 0),
        (1, 3, 0, 2, 4),
        (1, 4, 1, 1, 0),
        (1, 3, 0, 0, 1),
        (1, 1, 1, 0, 0),
        (1, 2, 0, 1, 1),
    ] {
        let mut raw = [0; 35];
        raw[..3].copy_from_slice(&[phase, rule, wanted]);
        raw[26] = up;
        raw[34] = down;
        assert_eq!(SharingIntent::from_bytes(raw), Err(StoreFailure::Corrupt));
    }
}

struct Layout(MetainfoBytes, FileId);

impl MetainfoLayout for Layout {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        let entries = [LayoutEntry::Payload {
            file_id: self.1,
            bytes: 16,
        }];
        Ok((
            self.0.clone(),
            FileManifest::new(manifest, 8, &entries).expect("manifest"),
        ))
    }
}

fn initial(policy: SharingPolicy) -> InitialSelection {
    let file_id = FileId::new(1).expect("file");
    let file = FileName {
        file_id,
        path: "file".into(),
        bytes: 16,
    };
    let names = TorrentNames::new("file".into(), false, vec![file]).expect("names");
    let layout = Layout(
        MetainfoBytes::new(b"fixture", ContentId::V1([7; 20]))
            .expect("bytes")
            .with_names(names.into()),
        file_id,
    );
    let input =
        SelectionInput::before_dispatch(&layout, ManifestId::new(1).expect("manifest"), &[file_id])
            .expect("files");
    InitialSelection {
        host_task_id: HostTaskId::from_bytes([4; 16]),
        start: Start::Paused,
        all_files: true,
        input,
        metainfo: layout.0,
        sharing: SharingIntent::new(&policy),
    }
}

#[test]
fn only_managed_policies_can_be_set_during_addition_even_when_paused() {
    for policy in [Disabled, DuringDownload(SharingGoal::CONTINUOUS)] {
        assert_eq!(initial(policy).check(), Ok(()));
    }
    for policy in [
        Always(SharingGoal::MANUAL_STOP),
        Seed(SharingGoal::CONTINUOUS),
    ] {
        assert_eq!(initial(policy).check(), Err(StoreFailure::InvalidPlan));
    }
}

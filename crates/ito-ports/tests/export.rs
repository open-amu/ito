//! No combination of a past publication and a fresh grant can authorize a second rename.

use ito_domain::{
    ControlVersion, Execution, ExecutionId, FileId, FileManifest, Generation, InstanceEpoch,
    InstanceId, LayoutEntry, ManifestId, SelectionKey, SelectionVersion, Session, TaskId,
};
use ito_ports::{
    export::{ExportPhase, ExportPlan, ExportProof, ExportRecord, ExportSource},
    files::FileIdentity,
    playback::{PlaybackGrant, PlaybackSource},
    store::{History, ProfileId, StoreEpoch},
};

fn prepared() -> (ExportRecord, PlaybackGrant) {
    let task = TaskId::new(1).expect("task");
    let file = FileId::new(2).expect("file");
    let manifest_id = ManifestId::new(3).expect("manifest");
    let layout = FileManifest::new(
        manifest_id,
        4,
        &[LayoutEntry::Payload {
            file_id: file,
            bytes: 9,
        }],
    )
    .expect("layout");
    let grant = PlaybackGrant {
        source: PlaybackSource::Direct(Execution {
            task,
            id: ExecutionId::new(1).expect("execution"),
            generation: Generation::new(1).expect("generation"),
            session: Session {
                instance: InstanceId::new(1).expect("instance"),
                epoch: InstanceEpoch::new(1).expect("epoch"),
            },
        }),
        selection: SelectionKey {
            manifest_id,
            selection_version: SelectionVersion::INITIAL,
        },
        file: layout.file(file).expect("span"),
        control_version: ControlVersion::INITIAL,
    };
    let record = ExportRecord {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(1).expect("first"),
        },
        source: ExportSource {
            task,
            file,
            control_version: grant.control_version,
            identity: FileIdentity::new(4).expect("source"),
            length: 9,
        },
        destination: [2; 32],
        parent: [3; 32],
        proof: ExportProof {
            token: FileIdentity::new(5).expect("copy"),
            inode: 6,
            length: 9,
            digest: [7; 32],
        },
        phase: ExportPhase::Prepared,
    };
    (record, grant)
}

#[test]
fn one_rename_requires_the_exact_preparation_and_cannot_be_reissued() {
    let (mut record, grant) = prepared();
    for phase in [
        ExportPhase::Prepared,
        ExportPhase::Publishing,
        ExportPhase::Published,
    ] {
        record.phase = phase;
        assert_eq!(
            ExportPlan::prepare_export(record.clone(), grant).is_ok(),
            phase == ExportPhase::Prepared
        );
        assert_eq!(
            ExportPlan::publish_export(&record, grant).is_ok(),
            phase == ExportPhase::Prepared
        );
        assert_eq!(
            ExportPlan::confirm_export(&record).is_ok(),
            phase == ExportPhase::Publishing
        );
        assert_eq!(record.phase, phase);
    }
    let (record, grant) = prepared();
    let history = record.history;
    let source = Some(&record.source);
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    assert!(prepare.matches(history, None, source));
    assert!(!prepare.matches(history, Some(&record), source));
    let issue = ExportPlan::publish_export(&record, grant).expect("rename right");
    assert!(issue.matches(history, Some(&record), source));
    assert!(!issue.matches(history, Some(issue.next()), source));
    assert!(!issue.matches(history, Some(&record), None));
    let mut changed = record.clone();
    changed.proof.inode += 1;
    assert!(!issue.matches(history, Some(&changed), source));
    changed.source.identity = FileIdentity::new(10).expect("replacement");
    assert!(!issue.matches(history, Some(&record), Some(&changed.source)));
    let restored = History {
        epoch: StoreEpoch::new(2).expect("next"),
        ..history
    };
    assert!(!issue.matches(restored, Some(&record), source));
    let confirm = ExportPlan::confirm_export(issue.next()).expect("confirm");
    assert!(confirm.matches(history, Some(issue.next()), None));
    assert!(!confirm.matches(history, Some(confirm.next()), None));
    assert!(!confirm.matches(restored, Some(issue.next()), None));
    assert_eq!(confirm.next().phase, ExportPhase::Published);
}

#[test]
fn an_unrelated_file_or_mismatched_proof_cannot_be_prepared() {
    let (record, grant) = prepared();
    for change in 0..6 {
        let mut invalid = record.clone();
        match change {
            0 => invalid.source.task = TaskId::new(2).expect("another task"),
            1 => invalid.source.file = FileId::new(3).expect("another file"),
            2 => invalid.source.length += 1,
            3 => invalid.proof.length += 1,
            4 => invalid.proof.token = invalid.source.identity,
            _ => invalid.proof.inode = 0,
        }
        assert!(ExportPlan::prepare_export(invalid.clone(), grant).is_err());
        assert!(ExportPlan::publish_export(&invalid, grant).is_err());
    }
}

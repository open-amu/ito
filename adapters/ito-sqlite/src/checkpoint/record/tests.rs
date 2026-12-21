//! Exercise slots independently of the projection transaction. These parent
//! keys model only the constraints the checkpoint migration may reference.

mod encoding;
mod fence;
mod slots;

use super::*;
use ito_domain::{
    Attempt, BindingId, CheckpointSerial, CreateAttempt, Execution, ExecutionId, FileId,
    FileManifest, Generation, InstanceEpoch, InstanceId, LayoutEntry, ManifestId, OutputId,
    Session, SharingInterval, SharingSample, SharingStats, SourceId, TaskId,
};
use ito_ports::{
    checkpoint::{Capture, DriverFormat, MAX_PIECES, MeterBaseline},
    files::{Artifact, FileIdentity, FileKind, Target},
    store::{ProfileId, StoreEpoch},
};

fn binding() -> Binding {
    Binding {
        id: BindingId::new(4).expect("binding"),
        attempt: CreateAttempt {
            number: Attempt::new(1).expect("attempt"),
            execution: Execution {
                task: TaskId::new(2).expect("task"),
                id: ExecutionId::new(3).expect("execution"),
                generation: Generation::new(1).expect("generation"),
                session: Session {
                    instance: InstanceId::new(6).expect("instance"),
                    epoch: InstanceEpoch::new(7).expect("session"),
                },
            },
        },
    }
}

fn selection(width: u64) -> Selection {
    let file_id = FileId::new(u64::MAX).expect("file");
    let manifest_id = ManifestId::new(8).expect("manifest");
    let layout = FileManifest::new(
        manifest_id,
        width,
        &[
            LayoutEntry::Padding { bytes: 2 },
            LayoutEntry::Payload { file_id, bytes: 14 },
        ],
    )
    .expect("layout");
    Selection::new(&layout, manifest_id, &[file_id]).expect("choice")
}

fn token(raw: u128) -> FileIdentity {
    FileIdentity::new(raw).expect("file token")
}

struct Fixture {
    db: Connection,
    format: DriverFormat,
    history: History,
    download: Download,
    choice: Selection,
    base: Manifest,
    payloads: Vec<Payload>,
}

impl Fixture {
    fn new() -> Self {
        let db = Connection::open_in_memory().expect("database");
        // The migration replaces the create-attempt guard. These codec
        // tests never issue a create. Baseline tests exercise the real DDL.
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE control_actions(control_id INTEGER PRIMARY KEY,execution_id INTEGER,
                binding_id INTEGER,kind TEXT,state TEXT,superseded_epoch INTEGER);
            CREATE TABLE attempts(effect_id INTEGER);
            CREATE TRIGGER guard_create_attempt BEFORE INSERT ON attempts
            BEGIN SELECT RAISE(ABORT,'unexpected create'); END;
            CREATE TABLE store_epochs(store_epoch INTEGER PRIMARY KEY);
            INSERT INTO store_epochs VALUES(1);
            CREATE TABLE store_meta(singleton INTEGER PRIMARY KEY,store_epoch INTEGER);
            INSERT INTO store_meta VALUES(1,1);
            CREATE TABLE bindings(execution_id INTEGER,binding_id INTEGER,PRIMARY KEY(execution_id,binding_id));
            INSERT INTO bindings VALUES(3,4);
            CREATE TABLE selections(execution_id INTEGER,selection_version INTEGER,PRIMARY KEY(execution_id,selection_version));
            INSERT INTO selections VALUES(3,1);
            CREATE TABLE content_layouts(execution_id INTEGER PRIMARY KEY,binding_id INTEGER);
            INSERT INTO content_layouts VALUES(3,4);
            CREATE TABLE selection_heads(execution_id INTEGER PRIMARY KEY,pending_version INTEGER,confirmed_version INTEGER);
            INSERT INTO selection_heads VALUES(3,NULL,1);").expect("parents");
        db.execute_batch(include_str!("../../../migrations/022_checkpoints.sql"))
            .expect("schema");
        db.execute_batch(include_str!("../../../migrations/024_sharing_meter.sql"))
            .expect("meter");
        let choice = selection(8);
        Self {
            db,
            format: DriverFormat::new("fixture/1").expect("driver format"),
            history: History {
                profile: ProfileId::new(12).expect("profile"),
                epoch: StoreEpoch::new(1).expect("history"),
            },
            download: Download {
                source: SourceId::new(9).expect("source"),
                output: OutputId::new(10).expect("output"),
            },
            base: Manifest {
                root: token(10),
                container: token(11),
                artifacts: vec![Artifact {
                    target: Target {
                        path: "edge".into(),
                        kind: FileKind::Boundary,
                    },
                    key: "edge".into(),
                    identity: token(12),
                }],
            },
            payloads: vec![Payload::new(choice.files()[0], token(u128::MAX))],
            choice,
        }
    }

    fn snapshot(&self, serial: u64) -> Checkpoint {
        self.measured(serial, MeterBaseline::Open)
    }

    fn measured(&self, serial: u64, meter: fn(SharingStats) -> MeterBaseline) -> Checkpoint {
        let sample = SharingSample {
            binding: binding(),
            monotonic_ms: 0,
            downloaded_bytes: 0,
            uploaded_bytes: 0,
        };
        let stats = SharingStats::new(sample.clone())
            .observe(
                SharingSample {
                    monotonic_ms: serial,
                    downloaded_bytes: serial,
                    ..sample
                },
                SharingInterval::Inactive,
            )
            .expect("progress");
        Checkpoint::new(
            CheckpointSerial::new(serial).expect("serial"),
            binding(),
            self.choice.clone(),
            Capture {
                format: self.format.clone(),
                verified: vec![true, false],
                downloaded_bytes: serial,
                uploaded_bytes: 0,
                active_ms: 0,
                needs_recheck: false,
            },
            meter(stats),
        )
        .expect("snapshot")
    }

    fn save(&self, serial: u64) -> Result<()> {
        save(
            &self.db,
            self.history,
            self.download,
            &self.snapshot(serial),
            &self.base,
            &self.payloads,
        )
    }

    fn load(&self) -> Result<Checkpoint> {
        load(
            &self.db,
            self.history,
            self.download,
            binding(),
            &self.choice,
            &self.base,
            &self.payloads,
        )
    }

    fn count(&self) -> usize {
        self.db
            .query_row("SELECT count(*) FROM checkpoints", [], |row| row.get(0))
            .expect("slots")
    }
}

//! Replay identifies the content even when the optional piece layers change.
//! Claims, sealed sources and metainfo must share one commit and retirement.

use super::*;
use ito_contracts::sources::Vault;
use ito_ports::{
    files::{FileKind, Target},
    sources::{
        ContentId, MAX_CIPHERTEXT_BYTES, MAX_METAINFO_BYTES, MAX_SOURCE_BYTES, MAX_SOURCES,
        MetainfoBytes, SourceKind, SourceList, SourceStore,
    },
};
use ito_runtime::SourceAdmissionError;

const CONFLICT: ServiceError = ServiceError::Storage(StoreFailure::RequestConflict);
const HYBRID: ContentId = ContentId::Hybrid {
    v1: [1; 20],
    v2: [2; 32],
};

// The trusted extractor is simulated here. Its parsing and hash calculations
// are exercised with the native library in the driver workspace.
fn input(content: ContentId) -> MetainfoBytes {
    MetainfoBytes::new(b"d4:infod4:name1:aee", content).expect("bounded metainfo")
}

fn sources(count: usize) -> SourceList {
    let mut list = SourceList::new();
    for index in 0..count {
        let mut endpoint = format!("https://mirror-{index}.example/announce?passkey=");
        endpoint.push_str(&"x".repeat(MAX_SOURCE_BYTES - endpoint.len()));
        list.push(SourceKind::Tracker, 0, &endpoint)
            .expect("tracker");
    }
    list
}

#[test]
fn creation_without_metainfo_records_its_absence_alongside_the_claim() {
    let (db, host, client, _dir, root) = setup();
    let (receipt, _) = accepted(&host, client, &root);
    let recorded: bool = db
        .reader()
        .query_row(
            "SELECT origin='absent' AND envelope IS NULL AND digest IS NULL
             AND v1 IS NULL AND v2 IS NULL FROM task_metainfo WHERE task_id=?1",
            [receipt.task.get()],
            |row| row.get(0),
        )
        .expect("explicit metainfo status");
    assert!(recorded);
    let files = host.files(&root);
    assert_eq!(files.load_metainfo(client.scope, receipt.task), Ok(None));
    assert_eq!(
        files.create_with_metainfo(client.create(1, 2, 3), &targets(), &input(HYBRID)),
        Err(CONFLICT)
    );
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn replay_matches_both_info_hashes_and_never_replaces_the_saved_piece_layers() {
    let (db, host, client, _dir, root) = setup();
    let files = host.files(&root);
    let request = client.create(1, 2, 3);
    let submit =
        |value: &MetainfoBytes| files.create_with_metainfo(request.clone(), &targets(), value);
    let original = MetainfoBytes::new(b"d4:infod4:name1:ae12:piece layersdee", HYBRID)
        .expect("with piece layers");
    let receipt = submit(&original).expect("admitted");
    let before = host.snapshot(client.scope, receipt.task);
    assert_eq!(submit(&input(HYBRID)), Ok(receipt));
    for changed in [
        ContentId::V1([1; 20]),
        ContentId::V2([2; 32]),
        ContentId::Hybrid {
            v1: [9; 20],
            v2: [2; 32],
        },
        ContentId::Hybrid {
            v1: [1; 20],
            v2: [9; 32],
        },
    ] {
        assert_eq!(submit(&input(changed)), Err(CONFLICT));
    }
    assert_eq!(files.create(request, &targets()), Err(CONFLICT));
    assert_eq!(
        files.load_metainfo(client.scope, receipt.task),
        Ok(Some(original))
    );
    assert_eq!(host.snapshot(client.scope, receipt.task), before);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(counts(&db), (1, 2, 2));
}

#[test]
fn metainfo_is_private_to_the_current_owner_and_survives_backup_activation() {
    let (db, host, client, _dir, root) = setup();
    let foreign = host.client(2);
    let request = client.create(1, 2, 3);
    let metainfo = input(ContentId::V1([3; 20]));
    let files = host.files(&root);
    let receipt = files
        .create_with_metainfo(request.clone(), &targets(), &metainfo)
        .expect("admitted");
    assert_eq!(files.load_metainfo(foreign.scope, receipt.task), Ok(None));
    let backup = Database::temporary();
    host.store
        .backup(&backup.path())
        .expect("consistent backup");
    host.store.revoke(client.scope.principal).expect("revoke");
    assert_eq!(
        files.load_metainfo(client.scope, receipt.task),
        Err(ServiceError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(
        files.create_with_metainfo(request, &targets(), &input(HYBRID)),
        Err(ServiceError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(db.totals(), Totals::created(1));
    host.close();

    let restored = backup.restore();
    let files = restored.files(&root);
    assert!(files.load_metainfo(client.scope, receipt.task).is_err());
    let renewed = restored.client(1);
    assert_eq!(
        files.load_metainfo(renewed.scope, receipt.task),
        Ok(Some(metainfo))
    );
    assert!(restored.snapshot(renewed.scope, receipt.task).is_frozen());
    restored.close();
}

#[test]
fn full_metainfo_with_maximum_targets_and_sealed_sources_fits_the_profile_budget() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::returning_bytes(MAX_CIPHERTEXT_BYTES);
    let list = sources(MAX_SOURCES);
    let targets: Vec<_> = (0..257)
        .map(|index| Target {
            path: format!("item-{index}"),
            kind: FileKind::Payload,
        })
        .collect();
    let metainfo = MetainfoBytes::new(vec![7; MAX_METAINFO_BYTES], ContentId::V2([7; 32]))
        .expect("maximum metainfo");
    let request = client.create(1, 2, 3);
    let files = host.files(&root);
    let sources = files.sources(&vault);
    let submit = || sources.create_with_metainfo(request.clone(), &targets, &list, &metainfo);
    let receipt = submit().expect("full admission");
    assert_eq!(submit(), Ok(receipt));
    assert_eq!(counts(&db), (1, 257, 257));
    assert_eq!(
        files.load_metainfo(client.scope, receipt.task),
        Ok(Some(metainfo))
    );
    let sealed = host
        .store
        .load_sources(client.scope, receipt.task)
        .expect("owner")
        .expect("sources");
    vault.verify(&sealed, &list);
    assert_eq!(vault.issued(), MAX_SOURCES);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn skipped_metainfo_writes_roll_back_creation_and_release_with_the_sealed_sources() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::default();
    let list = sources(1);
    let request = client.create(1, 2, 3);
    let metainfo = input(HYBRID);
    let files = host.files(&root);
    let sourced = files.sources(&vault);
    let submit = |value: &MetainfoBytes| {
        sourced.create_with_metainfo(request.clone(), &targets(), &list, value)
    };
    let sql = Connection::open(db.path()).expect("fault connection");
    sql.execute_batch(
        "CREATE TRIGGER skip_metainfo BEFORE INSERT ON task_metainfo
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .expect("interrupt admission");
    assert!(submit(&metainfo).is_err());
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(counts(&db), (0, 0, 0));
    assert_eq!(
        host.service.receipt(client.scope, request.command.id()),
        Ok(None)
    );
    assert!(
        !sql.prepare("SELECT 1 FROM network_sources")
            .expect("sources")
            .exists([])
            .expect("no credentials")
    );
    sql.execute_batch("DROP TRIGGER skip_metainfo")
        .expect("restore");
    let receipt = submit(&metainfo).expect("retry original request");
    let digest: Vec<u8> = sql
        .query_row("SELECT digest FROM task_metainfo", [], |row| row.get(0))
        .expect("admission digest");
    assert_eq!(digest.len(), 32);
    remove(&host, client, receipt);
    let before = host.snapshot(client.scope, receipt.task);
    let totals = db.totals();

    sql.execute_batch(
        "CREATE TRIGGER skip_metainfo BEFORE UPDATE OF envelope ON task_metainfo
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .expect("interrupt release");
    assert!(files.release(receipt.task).is_err());
    assert_eq!(host.snapshot(client.scope, receipt.task), before);
    assert_eq!(db.totals(), totals);
    assert_eq!(counts(&db), (1, 2, 2));
    assert_eq!(
        files.load_metainfo(client.scope, receipt.task),
        Ok(Some(metainfo.clone()))
    );
    let sealed = host
        .store
        .load_sources(client.scope, receipt.task)
        .expect("owner")
        .expect("retained");
    vault.verify(&sealed, &list);
    sql.execute_batch("DROP TRIGGER skip_metainfo")
        .expect("restore");
    assert_eq!(files.release(receipt.task), Ok(true));
    assert_eq!(db.totals().claims, 0);
    assert_eq!(files.load_metainfo(client.scope, receipt.task), Ok(None));
    assert_eq!(
        host.store.load_sources(client.scope, receipt.task),
        Ok(None)
    );
    let retained: bool = sql
        .query_row(
            "SELECT envelope IS NULL AND digest=?1 AND v1=?2 AND v2=?3 FROM task_metainfo",
            rusqlite::params![digest, [1u8; 20], [2u8; 32]],
            |row| row.get(0),
        )
        .expect("retained replay evidence");
    assert!(retained);
    let released = db.totals();
    assert_eq!(submit(&metainfo), Ok(receipt));
    let conflict = Err(SourceAdmissionError::Service(CONFLICT));
    assert_eq!(submit(&input(ContentId::V1([1; 20]))), conflict);
    assert_eq!(sourced.create(request, &targets(), &list), conflict);
    assert_eq!(db.totals(), released);
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn only_the_admitted_identity_can_commit_a_dispatch_and_receive_the_files() {
    use ito_domain::Attempt;
    use ito_ports::{files::WriteLease, store::Claim};

    let (db, host, client, _dir, root) = setup();
    let receipt = host
        .files(&root)
        .create_with_metainfo(client.create(1, 2, 3), &targets(), &input(HYBRID))
        .expect("admission");
    let task = receipt.task;
    let before = host.snapshot(client.scope, task);
    let group = host.store.manifest(host.history, task).expect("claim");
    let attempt = CreateAttempt {
        execution: before.execution(),
        number: Attempt::new(1).expect("first attempt"),
    };
    let plan =
        ito_engine::plan_dispatch(&before, attempt, Claim::held_by(&before), None).expect("ready");
    for registered in [
        None,
        Some(ContentId::V1([1; 20])),
        Some(ContentId::Hybrid {
            v1: [1; 20],
            v2: [3; 32],
        }),
    ] {
        let driver = Driver {
            registered,
            ..Driver::new(&host)
        };
        let lease = WriteLease::acquire(&root, group.clone()).expect("held independently");
        // Runtime must refuse even before trying to pin this busy group.
        assert_eq!(
            host.delivery(&driver).dispatch_files(task, &root),
            Err(StoreFailure::Unauthorized.into())
        );
        assert!(driver.held.lock().expect("writer").is_none());
        assert_eq!(
            host.store
                .dispatch_files(host.history, plan.clone(), &lease, registered),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(host.snapshot(client.scope, task), before);
        assert_eq!(db.totals(), Totals::created(1));
        assert_eq!(host.scheduler.usage(), Ok(Default::default()));
    }
    let correct = Driver {
        registered: Some(HYBRID),
        ..Driver::new(&host)
    };
    assert_eq!(
        host.delivery(&correct).dispatch_files(task, &root),
        Ok(attempt)
    );
    assert_eq!(
        host.snapshot(client.scope, task)
            .writers()
            .bindings()
            .count(),
        1
    );
    correct.stop();
}

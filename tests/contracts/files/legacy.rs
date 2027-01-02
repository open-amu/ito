//! New name restrictions must leave historical receipts replayable. Seed
//! a v1 manifest through the store without creating a now-forbidden name.

use super::*;
use ito_contracts::sources::Vault;
use ito_ports::{
    acceptance::{Admission, Assignment, Command, Request},
    files::{Artifact, FileIdentity, Target},
    sources::{SourceBinding, SourceKind, SourceList, SourceStore, SourceVault},
};
use ito_runtime::SourceAdmissionError;

fn accept_v1(
    host: &Host,
    root: &Root,
    request: Request,
    targets: &[Target],
    attached: Option<(&Vault, &SourceList)>,
) -> Receipt {
    let root = root.identity().expect("registered root");
    let store = &host.store;
    let admission = match attached {
        Some(_) => store.prepare_sourced_files(request.clone(), root, targets.to_vec(), None),
        None => store.prepare_files(request.clone(), root, targets.to_vec(), None),
    };
    let Admission::Create {
        task,
        execution,
        claim,
    } = admission.expect("reservation")
    else {
        panic!("fresh fixture");
    };
    let Command::Create(command) = request.command else {
        panic!("create");
    };
    let assignment = Assignment {
        task,
        execution,
        session: host.session,
    };
    let plan = ito_engine::plan_create(command, assignment, None, claim).expect("plan");
    let mut tokens = (1..)
        .filter_map(FileIdentity::new)
        .filter(|&token| token != root);
    let manifest = Manifest {
        root,
        container: tokens.next().expect("container"),
        artifacts: targets
            .iter()
            .map(|target| Artifact {
                key: target.path.to_lowercase(),
                target: target.clone(),
                identity: tokens.next().expect("artifact"),
            })
            .collect(),
    };
    if let Some((vault, sources)) = attached {
        let owner = SourceBinding {
            profile: host.history.profile,
            task,
            source: command.download.source,
        };
        let tag = vault.tag(owner, sources).expect("tag");
        let sealed = vault.seal_sources(owner, sources, tag).expect("seal");
        return store
            .commit_sourced_files(request, plan, manifest, sealed, None)
            .expect("sourced v1");
    }
    store
        .commit_files(request, plan, manifest, None)
        .expect("plain v1")
}

fn assert_unchanged(db: &Database, path: &std::path::Path) {
    let reservations: usize = db
        .reader()
        .query_row("SELECT count(*) FROM identity_reservations", [], |row| {
            row.get(0)
        })
        .expect("reservations");
    assert_eq!(reservations, 0);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(counts(db), (1, 2, 2));
    assert_eq!(fs::read_dir(path).expect("only the owner seal").count(), 1);
}

#[test]
fn a_previously_accepted_device_name_replays_but_cannot_reserve_a_new_identity() {
    let (db, host, client, dir, root) = setup();
    let mut input = targets();
    input[0].path = "COM0.bin".into();
    let request = client.create(1, 2, 3);
    let receipt = accept_v1(&host, &root, request.clone(), &input, None);
    let files = host.files(&root);
    assert_eq!(files.create(request.clone(), &input), Ok(receipt));
    assert_eq!(
        files.create(client.create(2, 4, 5), &input),
        Err(ServiceError::Storage(StoreFailure::Unauthorized))
    );
    let conflict = Err(ServiceError::Storage(StoreFailure::RequestConflict));
    let mut renamed = input.clone();
    renamed[0].path = "com0.bin".into();
    let mut changed = input.clone();
    changed[0].kind = ito_ports::files::FileKind::Hidden;
    input.reverse();
    for different in [input, renamed, changed] {
        assert_eq!(files.create(request.clone(), &different), conflict);
    }
    assert_unchanged(&db, dir.path());
}

fn trackers(first: &str, second: &str) -> SourceList {
    let mut list = SourceList::new();
    for url in [first, second] {
        list.push(SourceKind::Tracker, 0, url).expect("tracker");
    }
    list
}

#[test]
fn a_legacy_case_collision_replays_only_with_the_original_files_and_ordered_sources() {
    let (db, host, client, dir, root) = setup();
    let mut input = targets();
    input[0].path = "ß".into();
    input[1].path = "ss".into();
    let request = client.create(1, 2, 3);
    let vault = Vault::default();
    let first = "https://first.example/announce";
    let second = "https://second.example/announce";
    let original = trackers(first, second);
    let receipt = accept_v1(
        &host,
        &root,
        request.clone(),
        &input,
        Some((&vault, &original)),
    );
    let files = host.files(&root);
    let sourced = files.sources(&vault);
    let conflict = Err(SourceAdmissionError::from(StoreFailure::RequestConflict));
    assert_eq!(
        sourced.create(request.clone(), &input, &original),
        Ok(receipt)
    );
    assert_eq!(
        sourced.create(request.clone(), &input, &trackers(second, first)),
        conflict
    );
    assert_eq!(
        files.create(request.clone(), &input),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(
        sourced.create(client.create(2, 4, 5), &input, &original),
        Err(SourceAdmissionError::from(StoreFailure::InvalidPlan))
    );
    input.reverse();
    assert_eq!(sourced.create(request, &input, &original), conflict);
    assert_eq!(vault.issued(), 2);
    assert_unchanged(&db, dir.path());
}

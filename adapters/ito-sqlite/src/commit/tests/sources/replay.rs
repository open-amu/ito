//! The caller budget covers the proposed group, not an arbitrary previous
//! request. Probe actual SQLite row access, including both replay branches.

use super::*;
const GROUP_SIZE: usize = 257;

fn maximum() -> Manifest {
    let mut group = manifest();
    group.artifacts = (1..=GROUP_SIZE)
        .map(|i| {
            let path = format!("piece-{i}");
            Artifact {
                key: path.clone(),
                target: Target {
                    path,
                    kind: FileKind::Boundary,
                },
                identity: FileIdentity::new(100 + i as u128).expect("artifact"),
            }
        })
        .collect();
    group
}

fn targets(group: &Manifest) -> Vec<Target> {
    group
        .artifacts
        .iter()
        .map(|file| file.target.clone())
        .collect()
}

// The temporary view shadows only the writer's copy. A full read is the
// positive control: reaching the guarded row raises SQLite integer overflow.
fn fail_on_read(store: &SqliteStore, ordinal: usize) -> Result<()> {
    store.writer.transact(move |db| {
        db.execute_batch(&format!(
            "CREATE TEMP VIEW artifacts AS
             SELECT execution_id,ordinal,
                CASE WHEN ordinal={ordinal} THEN abs(-9223372036854775808) ELSE path END AS path,
                comparison_key,kind,file_token FROM main.artifacts;"
        ))?;
        Ok(())
    })
}

#[test]
fn bare_short_and_wrong_root_replays_never_touch_the_first_artifact() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let binding = owner(request.clone(), &plan);
    let commit = |group| {
        store.commit_sourced_files(
            request.clone(),
            plan.clone(),
            group,
            sources(binding, 1, 2),
            None,
        )
    };
    let group = maximum();
    let receipt = commit(group.clone()).expect("accept");
    assert_eq!(commit(group.clone()), Ok(receipt));
    fail_on_read(&store, 0)?;
    assert_eq!(commit(group.clone()), Err(StoreFailure::Unavailable));
    let conflict = StoreFailure::RequestConflict;
    assert_eq!(store.prepare(request.clone()), Err(conflict));
    assert_eq!(store.commit(request.clone(), plan.clone()), Err(conflict));
    assert_eq!(
        store.prepare_files(request.clone(), root(), vec![target()], None),
        Err(conflict)
    );
    assert_eq!(
        store.prepare_sourced_files(request.clone(), root(), vec![target()], None),
        Err(conflict)
    );
    assert_eq!(commit(manifest()), Err(conflict));
    let other = FileIdentity::new(42).expect("other root");
    assert_eq!(
        store.prepare_sourced_files(request.clone(), other, targets(&group), None),
        Err(conflict)
    );
    assert_eq!(
        commit(Manifest {
            root: other,
            ..group
        }),
        Err(conflict)
    );
    assert_acceptance(&open::reader(&path)?, 1);
    Ok(())
}

#[test]
fn ordered_comparison_stops_at_the_first_path_or_role_conflict() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let group = maximum();
    let commit = |group| store.commit_files(request.clone(), plan.clone(), group, None);
    let prepare =
        |group: &Manifest| store.prepare_files(request.clone(), root(), targets(group), None);
    let receipt = commit(group.clone()).expect("accept");
    assert_eq!(prepare(&group), Ok(Admission::Replay(receipt)));
    fail_on_read(&store, 1)?;
    assert_eq!(prepare(&group), Err(StoreFailure::Unavailable));
    let mut changed = group.clone();
    changed.artifacts[0].target.kind = FileKind::Hidden;
    let mut reordered = group;
    reordered.artifacts.swap(0, 1);
    for input in [changed, reordered] {
        assert_eq!(prepare(&input), Err(StoreFailure::RequestConflict));
        assert_eq!(commit(input), Err(StoreFailure::RequestConflict));
    }
    assert_acceptance(&open::reader(&path)?, 1);
    Ok(())
}

#[test]
fn matching_headers_still_require_exactly_the_declared_contiguous_positions() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let group = maximum();
    let commit = || store.commit_files(request.clone(), plan.clone(), group.clone(), None);
    let receipt = commit().expect("accept");
    for damaged in [
        "SELECT * FROM main.artifacts WHERE ordinal<>1",
        "SELECT * FROM main.artifacts WHERE ordinal<255",
        "SELECT * FROM main.artifacts UNION ALL SELECT * FROM main.artifacts WHERE ordinal=255",
    ] {
        store.writer.transact(move |db| {
            db.execute_batch(&format!("CREATE TEMP VIEW artifacts AS {damaged}"))?;
            Ok(())
        })?;
        assert_eq!(commit(), Err(StoreFailure::Corrupt), "{damaged}");
        store.writer.transact(|db| {
            db.execute_batch("DROP VIEW temp.artifacts")?;
            Ok(())
        })?;
        assert_eq!(commit(), Ok(receipt));
    }
    Ok(())
}

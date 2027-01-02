//! Indexed probes must reject both directions of ancestry in either
//! spelling while allowing arbitrary siblings with a common prefix.

use super::*;

#[test]
fn an_ancestor_or_descendant_cannot_shadow_a_boundary_under_either_key() -> Result<()> {
    let (dir, mode, request, plan) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let execution = plan.next().execution().id.get();
    store.commit(request, plan).expect("bare");
    let mut db = Connection::open(&path)?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO file_manifests VALUES(?1,randomblob(16),randomblob(16),1000)",
        [execution],
    )?;
    let insert = |ordinal, path: &str, key: &str| {
        tx.execute(
            "INSERT INTO artifacts VALUES(?1,?2,?3,?4,'boundary',randomblob(16))",
            rusqlite::params![execution, ordinal, path, key],
        )
    };
    assert_eq!(insert(0, "卷/a/b", "vol/A/B")?, 1);
    for (path, key) in [
        ("卷", "safe"),
        ("卷/a", "safe"),
        ("卷/a/b/c/d", "safe"),
        ("safe", "vol"),
        ("safe", "vol/A"),
        ("safe", "vol/A/B/C/D"),
    ] {
        assert_eq!(
            insert(1, path, key)
                .expect_err("conflict")
                .sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "{path} {key}"
        );
    }
    for (index, suffix) in ["0", "Z", "-", "_", ".part", "\u{2603}"].iter().enumerate() {
        assert_eq!(
            insert(
                index + 1,
                &format!("卷/a/b{suffix}"),
                &format!("vol/A/B{suffix}")
            )?,
            1
        );
    }
    tx.rollback()?;
    store.close()
}

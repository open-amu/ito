//! A held review is not durable proof. Only the verification transaction
//! can survive termination and authorize the restored tasks together.

use super::*;
use ito_contracts::Totals;
use std::io::Write;

const TEST: &str = "profile::faults::restore::a_kill_on_either_side_of_restore_verification_keeps_exactly_one_outcome";

#[test]
fn a_backup_with_a_live_writer_keeps_every_hold_even_after_a_later_clean_removal() {
    const NAME: &str = "profile::faults::restore::a_backup_with_a_live_writer_keeps_every_hold_even_after_a_later_clean_removal";
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let path = Path::new(&database);
        let options = ProfileOptions::new(path, Path::new(&root));
        let backup = path.with_extension("backup");
        let host = ManagedProfile::create(options.clone()).expect("create");
        let app = client(&host);
        let task = app.add(host_id(), &torrent(), only(1)).expect("live").task;
        eventually(|| running(&app.task_view(task).expect("running")));
        host.backup(&backup).expect("active backup");
        app.remove(task, None).expect("remove");
        eventually(|| app.task_view(task).expect("removed").record.released);
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
        let restored = ManagedProfile::restore(options, &backup).expect("restore old binding");
        assert_eq!(restored.restore_review(), Ok(None));
        let held = client(&restored).task_view(task).expect("visible");
        assert_eq!(
            held.status.activity,
            Activity::Blocked(TaskBlocker::Restore)
        );
        assert!(!held.record.released);
        println!("\n{}blocked", owner::READY);
        std::io::stdout().flush().expect("barrier");
        crash::hold_until_killed()
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    assert_eq!(
        owner::kill_frame(&db.path(), root.path(), NAME, 0),
        "blocked"
    );
    let count: i64 = db.reader().query_row(
        "SELECT count(*) FROM recovery_barrier, tasks JOIN claims USING(task_id)
         JOIN bindings USING(execution_id) WHERE verified=0 AND frozen_after_restore=1 AND bindings.active=1",
        [], |r| r.get(0)).expect("kept obligation");
    assert_eq!(count, 1);
}

#[test]
fn a_kill_on_either_side_of_restore_verification_keeps_exactly_one_outcome() {
    let key = HostTaskId::from_bytes([61; 16]);
    let supported = crash::temp_exit_proof();
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let path = Path::new(&database);
        let options = ProfileOptions::new(path, Path::new(&root));
        let restored = ManagedProfile::restore(options, &path.with_extension("backup"))
            .expect("same original");
        let review = restored.restore_review().expect("inspect original");
        assert_eq!(review.is_some(), supported);
        if env::var(CASE).expect("cut") == "1" {
            assert!(
                restored
                    .verify_restore(&review.expect("handoff"))
                    .expect("verified")
            );
        }
        println!("\n{}survey", owner::READY);
        std::io::stdout().flush().expect("barrier");
        crash::hold_until_killed()
    }
    for cut in 0..=usize::from(supported) {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let host =
            ManagedProfile::create(ProfileOptions::new(db.path(), root.path())).expect("create");
        let app = client(&host);
        let torrent = torrent();
        let row = app
            .add(key, &torrent, only(1).paused())
            .expect("paused task");
        host.backup(&db.path().with_extension("backup"))
            .expect("backup");
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(
            owner::kill_frame(&db.path(), root.path(), TEST, cut),
            "survey"
        );
        let expected = Totals {
            events: if cut == 0 { 2 } else { 3 },
            ..Totals::created(1)
        };
        for _ in 0..2 {
            let reopened = reopen(&db.path(), root.path());
            assert_eq!(reopened.restore_review(), Ok(None));
            let current = client(&reopened);
            assert_eq!(current.add(key, &torrent, only(1).paused()), Ok(row));
            let state = db.reader().query_row(
                "SELECT verified, frozen_after_restore FROM recovery_barrier, tasks WHERE task_id=?1",
                [row.task.get()], |r| Ok((r.get::<_,bool>(0)?,r.get::<_,bool>(1)?))
            ).expect("exact barrier");
            assert_eq!(state, (cut == 1, cut == 0));
            assert_eq!(db.totals(), expected);
            assert_eq!(
                reopened.shutdown(Duration::from_secs(15)),
                Ok(ShutdownState::Clean)
            );
        }
    }
}

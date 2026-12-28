//! A delayed checkpoint grants no access to a moved or replaced file.

use super::*;
use ito_ports::store::StoreFailure;

#[test]
fn only_the_original_files_of_a_running_choice_pass_the_transfer_audit() {
    let t = Trial::new(pieces::metadata(), 64);
    let check = |task: &Task| t.driver.check_transfer_files(task);
    assert_eq!(check(&t.snapshot()), Err(DriverError::Unauthorized));
    let running = t.confirm(&[file(2)]);
    let totals = t.db.totals();
    assert_eq!(check(&running), Ok(()));
    let path = fs::read_dir(directory(&t))
        .expect("group")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected payload");
    let away = t.dir.path().join("moved");
    fs::rename(&path, &away).expect("move payload");
    let denied = Err(DriverError::Storage(StoreFailure::Unauthorized));
    assert_eq!(check(&running), denied);
    fs::write(&path, b"replacement").expect("other file");
    assert_eq!(check(&running), denied);
    assert_eq!(fs::read(&path).expect("preserved"), b"replacement");
    fs::remove_file(&path).expect("remove replacement");
    fs::rename(&away, &path).expect("return payload");
    assert_eq!(check(&running), Ok(()));
    assert_eq!(t.snapshot(), running);
    assert_eq!(t.db.totals(), totals);
    assert!(!t.settle().transferring);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    pause(&t, 3);
    assert_eq!(check(&t.snapshot()), Err(DriverError::Unauthorized));
    assert_eq!(check(&running), Err(DriverError::Pending));
    assert!(t.settle().paused);
    t.driver.close().expect("join");
}

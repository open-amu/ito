//! Windows can release a byte lock on owner death while a child still has
//! the file handle. Test sharing conflicts, including SQLite's own opens.

use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use ito_contracts::{ManagedDir, crash, managed};
use ito_fs::Root;
use ito_ports::files::{FileId, FileRoot, PayloadRoot};
use ito_runtime::SystemClock;
use ito_sqlite::ProcessLock;
use ito_winfs_sys::handles;

const TEST: &str =
    "locks::inheritance::a_surviving_child_inherits_no_database_lock_or_payload_handle";
const OWNER: &str = "ITO_HANDLE_OWNER";
const CHILD: &str = "ITO_HANDLE_CHILD";
const CONTROL: &str = "inheritable";
const TIMEOUT: Duration = Duration::from_secs(30);

fn command() -> Command {
    let mut command = Command::new(env::current_exe().expect("test binary"));
    command.args(["--exact", TEST, "--nocapture"]);
    command
}

// Use a dedicated owner so no concurrent test can launch another inheritor.
fn owner(directory: &Path) {
    let path = directory.join("store.db");
    let (store, _lock) = ProcessLock::create(&path, SystemClock).expect("open profile");
    let root = Root::create_and_register(&directory.join("data"), store.history().profile)
        .expect("register");
    let group = root.prepare(&managed::boundary_targets()).expect("base");
    let selected = FileId::new(7).expect("file");
    let payloads = root
        .prepare_payloads(&group, &[selected], None)
        .expect("prepare");
    let mut writer = root.write_handle(&group).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&group, &payloads).expect("pin"))
        .expect("install");
    writer.write_boundary_at(0, 0, b"edge").expect("boundary");
    writer.write_payload_at(selected, 0, b"data").expect("data");

    // Replace stderr. Its original file can only reach this child through
    // general handle inheritance, independently of the three stdio slots.
    let members = format!("{} {}", group.name(), payloads[0].artifact.target.path);
    command()
        .env_remove(OWNER)
        .env(CHILD, members)
        .stderr(Stdio::null())
        .status()
        .expect("spawn inheritor");
    println!("\n{}", crash::NORMAL_EXIT);
    io::stdout().flush().expect("unexpected return");
    panic!("the owner must be killed before its child exits");
}

fn inheritor(members: &str) {
    println!("\nHOLD {members}");
    io::stdout().flush().expect("announce live child");
    let mut gate = [0];
    io::stdin().read_exact(&mut gate).expect("wait for checks");
    assert_eq!(gate, [1]);
    println!("RELEASED");
}

fn pins(directory: &Path, members: &str) -> [(&'static str, PathBuf); 11] {
    let (name, payload) = members.split_once(' ').expect("group and selected file");
    let root = directory.join("data");
    let group = root.join(name);
    let (volume, object) = handles::identity(&super::super::pin(&root)).expect("root identity");
    let registration = handles::local_app_data()
        .expect("lock directory")
        .join("Ito/fs-locks")
        .join(format!("{volume:016x}-{object:032x}.lock"));
    [
        ("database", directory.join("store.db")),
        ("WAL", directory.join("store.db-wal")),
        ("shared memory", directory.join("store.db-shm")),
        ("profile lock", directory.join("store.db.ito-lock")),
        ("lifetime lock", directory.join("store.db.ito-life")),
        ("registration", registration),
        ("seal", root.join(".ito-owner")),
        ("lease", root.join(format!(".ito-lease-{name}"))),
        ("boundary", group.join("edge")),
        ("checkpoint", group.join("checkpoint")),
        ("payload", group.join(payload)),
    ]
}

fn exclusive(path: &Path) -> io::Result<File> {
    File::options().read(true).share_mode(0).open(path)
}

fn held(name: &str, path: &Path) {
    let error = exclusive(path).expect_err(name);
    assert_eq!(error.raw_os_error(), Some(32), "{name}");
}

#[test]
fn a_surviving_child_inherits_no_database_lock_or_payload_handle() {
    if let Some(directory) = env::var_os(OWNER) {
        return owner(Path::new(&directory));
    }
    if let Ok(members) = env::var(CHILD) {
        return inheritor(&members);
    }

    let temp = ManagedDir::new().expect("private directory");
    let control = temp.path().join(CONTROL);
    let mut host = command()
        .env(OWNER, temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(File::create_new(&control).expect("positive control"))
        .spawn()
        .expect("spawn owner");
    let pipe = host.stdout.take().expect("shared output");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut released = false;
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("read to EOF");
            assert_ne!(line, crash::NORMAL_EXIT);
            if let Some(members) = line.strip_prefix("HOLD ") {
                send.try_send(members.to_owned()).expect("one child");
            }
            released |= line == "RELEASED";
        }
        assert!(released, "inheritor left before the final checks");
    });
    let ready = receive.recv_timeout(TIMEOUT);
    if ready.is_err() {
        crash::reap(&mut host);
    }
    let files = pins(temp.path(), &ready.expect("live inheritor"));
    for (name, path) in &files {
        held(name, path);
    }
    held(CONTROL, &control);
    // The grandchild waits on this same pipe across its parent's death.
    let input = host.stdin.as_ref().expect("parent gate").as_handle();
    let mut gate = File::from(input.try_clone_to_owned().expect("keep gate open"));
    crash::kill_at_barrier(&mut host);
    for (name, path) in &files {
        exclusive(path).expect(name);
    }
    held(CONTROL, &control);
    gate.write_all(&[1]).expect("release live child");
    drop(gate);
    reader.join().expect("read child response and EOF");
    exclusive(&control).expect("positive control released");
    temp.close().expect("no retained files");
}

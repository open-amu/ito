//! T05. Kill a separately registered host while another process holds an
//! authorized writer. Only killing the survivor can make the group drainable.

use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{Artifact, FileIdentity, FileRoot, Manifest},
    store::StoreFailure,
};
use tempfile::tempdir;

use super::{payload, profile};

const ROLE: &str = "ITO_TEST_ROOT_ROLE";
const TEST: &str = "survivor::a_surviving_driver_excludes_a_replacement_after_host_death";

#[test]
fn a_surviving_driver_excludes_a_replacement_after_host_death() {
    if let Ok(role) = env::var(ROLE) {
        run_child(&role);
        return;
    }
    let parent = tempdir().expect("workspace");
    let path = parent.path().join("managed");
    fs::create_dir(&path).expect("private directory");
    let initial = Root::register(&path, profile(1)).expect("bootstrap");
    let manifest = initial.prepare(&[payload("video")]).expect("prepare");
    initial.close();

    let mut host = Process::start("host", &path, &manifest);
    assert_eq!(
        Root::register(&path, profile(1)).err(),
        Some(StoreFailure::Busy)
    );
    let mut driver = Process::start("driver", &path, &manifest);
    host.kill();
    assert_eq!(
        Root::register(parent.path(), profile(2)).err(),
        Some(StoreFailure::Busy)
    );
    assert_eq!(
        Root::register(&path, profile(2)).err(),
        Some(StoreFailure::Unauthorized)
    );
    let restarted = Root::register(&path, profile(1)).expect("replacement host");
    assert_eq!(
        restarted.write_handle(&manifest).err(),
        Some(StoreFailure::Busy)
    );
    assert_eq!(restarted.drain(&manifest).err(), Some(StoreFailure::Busy));
    let mut bytes = Vec::new();
    restarted
        .reader(&manifest, 0)
        .expect("reader")
        .read_to_end(&mut bytes)
        .expect("read");
    assert_eq!(bytes, b"survivor");
    driver.kill();
    restarted
        .drain(&manifest)
        .expect("process locks released")
        .close();
    let mut next = restarted.write_handle(&manifest).expect("replacement");
    next.write_all(0, b"+next").expect("append");
    next.close().expect("sync");
    assert_eq!(
        fs::read(path.join(&manifest.name).join("video")).expect("data"),
        b"survivor+next"
    );
}

fn run_child(role: &str) {
    let path = env::var_os("ITO_TEST_ROOT_DIR").expect("path");
    let path = Path::new(&path);
    match role {
        "host" => {
            let _root = Root::register(path, profile(1)).expect("host");
            wait_for_kill();
        }
        "driver" => {
            let number = |name| {
                env::var(name)
                    .expect("field")
                    .parse::<u64>()
                    .expect("number")
            };
            let device = number("ITO_TEST_ROOT_VOLUME");
            let object = |name| FileIdentity {
                device,
                inode: number(name),
            };
            let manifest = Manifest {
                root: object("ITO_TEST_ROOT_OBJECT"),
                container: object("ITO_TEST_ROOT_CONTAINER"),
                name: env::var("ITO_TEST_ROOT_NAME").expect("container"),
                artifacts: vec![Artifact {
                    target: payload("video"),
                    key: "video".into(),
                    identity: object("ITO_TEST_ROOT_VIDEO"),
                }],
            };
            let mut writer = WriteHandle::attach(path, profile(1), &manifest).expect("driver");
            writer.write_all(0, b"survivor").expect("before restart");
            wait_for_kill();
        }
        _ => panic!("unexpected role"),
    }
}

fn wait_for_kill() {
    println!("LOCKED");
    io::stdout().flush().expect("signal ready");
    let _ = io::stdin().read_exact(&mut [0]);
}

struct Process(Child);

impl Process {
    fn start(role: &str, path: &Path, manifest: &Manifest) -> Self {
        let mut process = Self(
            Command::new(env::current_exe().expect("test executable"))
                .args(["--exact", TEST, "--nocapture"])
                .env(ROLE, role)
                .env("ITO_TEST_ROOT_DIR", path)
                .env("ITO_TEST_ROOT_VOLUME", manifest.root.device.to_string())
                .env("ITO_TEST_ROOT_OBJECT", manifest.root.inode.to_string())
                .env(
                    "ITO_TEST_ROOT_CONTAINER",
                    manifest.container.inode.to_string(),
                )
                .env("ITO_TEST_ROOT_NAME", &manifest.name)
                .env(
                    "ITO_TEST_ROOT_VIDEO",
                    manifest.artifacts[0].identity.inode.to_string(),
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("child"),
        );
        let output = process.0.stdout.take().expect("ready pipe");
        let (ready, wait) = mpsc::sync_channel(1);
        let reader = thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if line.expect("child status").ends_with("LOCKED") {
                    let _ = ready.send(());
                    return;
                }
            }
        });
        wait.recv_timeout(Duration::from_secs(15))
            .expect("child ready");
        reader.join().expect("reader");
        process
    }

    fn kill(&mut self) {
        self.0.kill().expect("kill child");
        assert!(!self.0.wait().expect("reap").success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

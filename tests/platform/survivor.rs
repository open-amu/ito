//! T05. Kill a separately registered host while another process holds an
//! authorized writer. Only killing the survivor can make the group drainable.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use ito_contracts::crash::retry_busy;
use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{Artifact, FileId, FileIdentity, FileKind, FileRoot, Manifest, PayloadRoot, Target},
    store::{ProfileId, StoreFailure},
};
use tempfile::tempdir;

fn video() -> Target {
    Target {
        path: "video".into(),
        kind: FileKind::Payload,
    }
}

fn boundary() -> Target {
    Target {
        path: "boundary".into(),
        kind: FileKind::Boundary,
    }
}

const ROLE: &str = "ITO_TEST_ROOT_ROLE";
const TEST: &str = "a_surviving_driver_excludes_a_replacement_after_host_death";

#[test]
fn a_surviving_driver_excludes_a_replacement_after_host_death() {
    if let Ok(role) = env::var(ROLE) {
        run_child(&role);
        return;
    }
    let parent = tempdir().expect("workspace");
    let path = parent.path().join("managed");
    ito_contracts::create_private_directory(&path).expect("private directory");
    let owner = ProfileId::new(1).expect("owner");
    let other = ProfileId::new(2).expect("other");
    let initial = Root::register(&path, owner).expect("bootstrap");
    let manifest = initial.prepare(&[video()]).expect("prepare");
    initial.close();

    let mut host = Process::start("host", &path, &manifest);
    assert_eq!(Root::register(&path, owner).err(), Some(StoreFailure::Busy));
    let mut driver = Process::start("driver", &path, &manifest);
    host.kill();
    assert_eq!(
        Root::register(parent.path(), other).err(),
        Some(StoreFailure::Busy)
    );
    assert_eq!(
        retry_busy(
            || Root::register(&path, other),
            |e| *e == StoreFailure::Busy
        )
        .err(),
        Some(StoreFailure::Unauthorized)
    );
    let restarted = Root::register(&path, owner).expect("replacement host");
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
    let original = path.join(manifest.name());
    let moved = parent.path().join("detached");
    #[cfg(unix)]
    fs::rename(&original, &moved).expect("move a running driver's group");
    #[cfg(windows)]
    assert_eq!(
        fs::rename(&original, &moved)
            .expect_err("pinned directory")
            .raw_os_error(),
        Some(32)
    );
    assert_eq!(restarted.drain(&manifest).err(), Some(StoreFailure::Busy));
    driver.kill();
    retry_busy(|| restarted.drain(&manifest), |e| *e == StoreFailure::Busy)
        .expect("process locks released")
        .close();
    #[cfg(unix)]
    fs::rename(moved, original).expect("return group");
    let mut next = restarted.write_handle(&manifest).expect("replacement");
    next.write_all(0, b"+next").expect("append");
    next.close().expect("sync");
    assert_eq!(
        fs::read(path.join(manifest.name()).join("video")).expect("data"),
        b"survivor+next"
    );

    // An in-flight selection can outlive both the issuing host registration
    // and the primary writer. It must still hold the very same drain lock.
    let group = restarted.prepare(&[boundary()]).expect("auxiliary group");
    restarted.close();
    let mut pending = Process::start("pending", &path, &group);
    let replacement = Root::register(&path, owner).expect("same profile");
    assert_eq!(replacement.drain(&group).err(), Some(StoreFailure::Busy));
    pending.kill();
    retry_busy(|| replacement.drain(&group), |e| *e == StoreFailure::Busy)
        .expect("pending pins gone")
        .close();
}

fn run_child(role: &str) {
    let path = env::var_os("ITO_TEST_ROOT_DIR").expect("path");
    let path = Path::new(&path);
    let owner = ProfileId::new(1).expect("owner");
    match role {
        "host" => {
            let _root = Root::register(path, owner).expect("host");
            wait_for_kill();
        }
        "driver" | "pending" => {
            let number = |name| {
                env::var(name)
                    .expect("field")
                    .parse::<u128>()
                    .expect("number")
            };
            let object = |name| FileIdentity::new(number(name)).expect("token");
            let target = if role == "pending" {
                boundary()
            } else {
                video()
            };
            let manifest = Manifest {
                root: object("ITO_TEST_ROOT_OBJECT"),
                container: object("ITO_TEST_ROOT_CONTAINER"),
                artifacts: vec![Artifact {
                    key: target.path.clone(),
                    target,
                    identity: object("ITO_TEST_ROOT_MEMBER"),
                }],
            };
            if role == "pending" {
                let root = Root::register(path, owner).expect("temporary host");
                let writer = root.write_handle(&manifest).expect("primary writer");
                let file_id = FileId::new(42).expect("file");
                let files = root
                    .prepare_payloads(&manifest, &[file_id], None)
                    .expect("payload");
                let _pins = root
                    .pin_payloads(&manifest, &files)
                    .expect("pending transfer");
                writer.close().expect("only the payload pins survive");
                root.close();
                wait_for_kill();
                return;
            }
            let mut writer = WriteHandle::attach(path, owner, &manifest).expect("driver");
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
    #[cfg(windows)]
    fs::write(
        Path::new(&env::var_os("ITO_TEST_ROOT_DIR").expect("path")).join("clean"),
        b"exited",
    )
    .expect("normal exit marker");
}

struct Process(Child, #[cfg(windows)] std::path::PathBuf);

impl Process {
    fn start(role: &str, path: &Path, manifest: &Manifest) -> Self {
        let mut process = Self(
            Command::new(env::current_exe().expect("test executable"))
                .args(["--exact", TEST, "--nocapture"])
                .env(ROLE, role)
                .env("ITO_TEST_ROOT_DIR", path)
                .env("ITO_TEST_ROOT_OBJECT", manifest.root.get().to_string())
                .env(
                    "ITO_TEST_ROOT_CONTAINER",
                    manifest.container.get().to_string(),
                )
                .env(
                    "ITO_TEST_ROOT_MEMBER",
                    manifest.artifacts[0].identity.get().to_string(),
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("child"),
            #[cfg(windows)]
            path.join("clean"),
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
        ito_contracts::crash::kill_at_barrier(&mut self.0);
        #[cfg(windows)]
        assert!(!self.1.try_exists().expect("exit marker"));
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        ito_contracts::crash::reap(&mut self.0);
    }
}

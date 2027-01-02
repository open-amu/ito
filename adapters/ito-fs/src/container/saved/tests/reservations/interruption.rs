//! Kill the real file owner while it holds its lease. The store test
//! double persists only a number so each cut can be inspected separately.

use super::*;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const TARGET: &str = "ITO_FS_CREATION_TARGET";
const CUT: &str = "ITO_FS_CREATION_CUT";
const RECORD: &str = "ITO_FS_CREATION_RECORD";

fn stop(at: &str) {
    if env::var_os(TARGET).is_none() || env::var(CUT).as_deref() != Ok(at) {
        return;
    }
    println!("\nAT-CUT");
    io::stdout().flush().expect("signal");
    let _ = io::stdin().read_exact(&mut [0]);
    panic!("only the parent may terminate this child");
}

pub(in crate::container::saved) fn after_creation(count: usize) {
    match count {
        127 => stop("batch-first"),
        255 => stop("batch-second"),
        _ => {}
    }
}

pub(in crate::container::saved) fn before_stamp() {
    stop("unmarked");
}

pub(in crate::container::saved) fn before_write() {
    stop("authorized");
}

struct Durable(PathBuf);

impl Durable {
    fn read(&self) -> Option<NonZeroU128> {
        match fs::read(&self.0) {
            Ok(raw) => NonZeroU128::new(u128::from_be_bytes(raw.try_into().expect("number"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => panic!("read journal: {e}"),
        }
    }
}

impl MaterializationStore for Durable {
    fn materialize(
        &self,
        _base: &Manifest,
        _payload: &Payload,
        observed: Option<NonZeroU128>,
    ) -> Result<Option<NonZeroU128>> {
        if let Some(id) = observed {
            stop("marked");
            let mut file = fs::File::create_new(&self.0).expect("one identity");
            file.write_all(&id.get().to_be_bytes()).expect("record");
            file.sync_all().expect("durable");
            stop("committed");
        } else {
            stop("reserved");
        }
        Ok(self.read())
    }
}

fn attempt(root: &Root, base: &Manifest, payload: &Payload, bytes: &[u8]) -> Result<()> {
    let mut writer = root.write_handle(base)?;
    writer.install_payloads(root.pin_payloads(base, std::slice::from_ref(payload))?)?;
    writer.write_payload_at(payload.file_id, 0, bytes)?;
    writer.close()
}

fn child(dir: &Path) {
    let root = Root::open_downloads(dir)
        .expect("root")
        .expect("registered");
    let journal = Arc::new(Durable(dir.join("test-journal")));
    root.configure_files(journal, crate::OpenFiles::new(0))
        .expect("configure");
    let data = env::var(RECORD).expect("manifest");
    let mut fields = data.split(',');
    let mut token = || {
        FileIdentity::new(fields.next().expect("field").parse().expect("number")).expect("token")
    };
    let base = Manifest {
        root: token(),
        container: token(),
        artifacts: vec![Artifact {
            target: Target {
                kind: FileKind::Boundary,
                path: "edge".into(),
            },
            key: "edge".into(),
            identity: token(),
        }],
    };
    if env::var(CUT).expect("cut").starts_with("batch") {
        let _files = reserved(&root, &base, 256);
        panic!("missed batch interruption");
    }
    let id = FileId::new(LAST_NONEMPTY as u64 + 1).expect("file");
    let mut payload = Payload::new(id, token());
    payload.saved = Some(SavedFile {
        identity: payload.artifact.identity,
        parent: token(),
        path: format!("Album/{}", id.get()),
        inode: None,
    });
    let result = attempt(&root, &base, &payload, b"forbidden");
    panic!("missed kill: {result:?}");
}

fn kill(dir: &Path, cut: &str, base: &Manifest, payload: Option<&Payload>) {
    let mut tokens = vec![base.root, base.container, base.artifacts[0].identity];
    if let Some(payload) = payload {
        tokens.extend([
            payload.artifact.identity,
            payload.saved.as_ref().expect("reservation").parent,
        ]);
    }
    let record = tokens
        .iter()
        .map(|token| token.get().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let module = module_path!().split_once("::").expect("crate").1;
    #[cfg(unix)]
    let quiet = crate::guard::children::before_spawn(|| {});
    let mut child = Command::new(env::current_exe().expect("test"))
        .arg("--exact")
        .arg(format!(
            "{module}::kill_during_first_creation_never_replaces_a_bound_object_or_exposes_a_byte"
        ))
        .arg("--nocapture")
        .env(TARGET, dir)
        .env(CUT, cut)
        .env(RECORD, record)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("child");
    #[cfg(unix)]
    drop(quiet);
    let _gate = child.stdin.take().expect("hold stdin");
    let stdout = child.stdout.take().expect("child signal");
    let (tx, rx) = mpsc::sync_channel(1);
    let monitor = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if line.expect("progress") == "AT-CUT" {
                let _ = tx.send(());
                break;
            }
        }
    });
    let ready = rx.recv_timeout(Duration::from_secs(60));
    let live = child.try_wait();
    let killed = child.kill();
    let status = child.wait().expect("wait");
    monitor.join().expect("join");
    ready.expect("reached requested cut");
    assert!(live.expect("live").is_none());
    killed.expect("forced exit");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
    }
    #[cfg(windows)]
    assert_eq!(status.code(), Some(1));
}

// Windows may report process exit before the byte-range locks disappear.
// The original root and an exclusive drain must both be acquired again.
fn reacquire<T>(mut get: impl FnMut() -> Result<T>) -> Result<T> {
    #[cfg(windows)]
    {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            match get() {
                Err(StoreFailure::Busy) if std::time::Instant::now() < deadline => {
                    thread::yield_now()
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    get()
}

#[test]
fn kill_during_first_creation_never_replaces_a_bound_object_or_exposes_a_byte() {
    if let Some(dir) = env::var_os(TARGET) {
        return child(Path::new(&dir));
    }
    for stage in ["reserved", "unmarked", "marked", "committed", "authorized"] {
        let (scratch, base, root) = output();
        let journal = Arc::new(Durable(scratch.0.join("test-journal")));
        root.configure_files(journal.clone(), crate::OpenFiles::new(0))
            .expect("configured");
        let files = reserved(&root, &base, LAST_NONEMPTY + 2);
        let target = &files[LAST_NONEMPTY];
        let path = scratch.0.join(paths(&files)[LAST_NONEMPTY]);
        root.close();
        kill(&scratch.0, stage, &base, Some(target));
        let committed = matches!(stage, "committed" | "authorized");
        let prior = journal.read();
        assert_eq!(prior.is_some(), committed);
        if stage == "reserved" {
            assert!(!path.exists());
        } else {
            assert_eq!(fs::read(&path).expect("empty"), b"");
        }
        let root = reacquire(|| Root::open_downloads(&scratch.0))
            .expect("reopen")
            .expect("registered");
        drop(reacquire(|| root.drain(&base)).expect("previous lease gone"));
        root.configure_files(journal.clone(), crate::OpenFiles::new(0))
            .expect("configure");
        if stage == "unmarked" {
            // No ownership proof exists in this cut. The host, never Ito,
            // must move the unclaimed entry before creation can resume.
            assert_eq!(
                attempt(&root, &base, target, b"wrong"),
                Err(StoreFailure::Unauthorized)
            );
            assert_eq!(journal.read(), None);
            assert_eq!(fs::read(&path).expect("not adopted"), b"");
            fs::rename(&path, scratch.0.join("unmarked")).expect("owner released name");
        }
        if committed {
            let moved = scratch.0.join("original");
            fs::rename(&path, &moved).expect("move confirmed");
            assert_eq!(
                attempt(&root, &base, target, b"wrong"),
                Err(StoreFailure::Unauthorized)
            );
            assert!(!path.exists());
            fs::rename(moved, &path).expect("return original");
        }
        attempt(&root, &base, target, b"fresh").expect("complete authorized write");
        assert_eq!(fs::read(&path).expect("read after close"), b"fresh");
        let after = journal.read().expect("confirmed");
        if let Some(old) = prior {
            assert_eq!(after, old);
        }
        assert_eq!(
            after.get(),
            os::identity(&fs::File::open(path).expect("file"))
                .expect("identity")
                .inode()
        );
    }
}

#[test]
fn kill_in_the_first_or_second_page_never_adopts_an_uncommitted_batch() {
    for (cut, created) in [("batch-first", 127), ("batch-second", 255)] {
        let (scratch, base, root) = output();
        root.close();
        kill(&scratch.0, cut, &base, None);
        let root = reacquire(|| Root::open_downloads(&scratch.0))
            .expect("reopen")
            .expect("registered");
        drop(reacquire(|| root.drain(&base)).expect("released child"));
        root.configure_files(Arc::new(Journal::default()), crate::OpenFiles::new(0))
            .expect("configure");
        let old = scratch.0.join("Album");
        assert_eq!(fs::read_dir(&old).expect("original").count(), created);
        let files = reserved(&root, &base, 256);
        assert!(files.iter().all(|file| {
            file.saved
                .as_ref()
                .is_some_and(|saved| saved.inode.is_some() && saved.path.starts_with("Album(1)/"))
        }));
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
            .expect("install");
        assert_eq!(root.pinned_payloads(), 2);
        writer
            .write_payload_at(files[0].file_id, 0, b"next")
            .expect("retry");
        writer.close().expect("release");
        assert_eq!(fs::read(old.join("1")).expect("orphan"), b"");
        assert_eq!(
            fs::read(scratch.0.join(paths(&files)[0])).expect("current"),
            b"next"
        );
    }
}

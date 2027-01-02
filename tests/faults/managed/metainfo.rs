//! A killed host leaves the original bytes on a live claim. A sibling
//! already released must keep only replay evidence for the same content.

#[path = "metainfo/legacy.rs"]
mod legacy;

use super::*;
use ito_contracts::{Host, crash};
use ito_ports::sources::{ContentId, MetainfoBytes};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const DATABASE: &str = "ITO_METAINFO_DATABASE";
const TEST: &str =
    "metainfo::a_kill_keeps_the_live_metainfo_and_only_replay_evidence_after_release";
const READY: &str = "METAINFO_COMMITTED";

fn metainfo() -> MetainfoBytes {
    MetainfoBytes::new(b"d4:infod4:name1:aee", ContentId::V1([8; 20])).expect("bounded metainfo")
}

fn commit(path: &Path) -> ! {
    let host = Host::attach(path);
    let client = host.client(1);
    let root = Root::register(&path.with_extension("files"), host.history.profile).expect("root");
    let files = host.files(&root);
    let create = |request, output| {
        files
            .create_with_metainfo(
                client.create(request, 20, output),
                &managed::targets(),
                &metainfo(),
            )
            .expect("committed metainfo")
    };
    create(1, 30);
    let removed = create(2, 31);
    host.service
        .submit(client.remove(3, removed.task, removed.control_version))
        .expect("remove");
    assert_eq!(files.release(removed.task), Ok(true));
    legacy::supply(path, &host, &root);
    legacy::queue(&host, &root);

    println!("\n{READY}");
    io::stdout().flush().expect("committed barrier");
    let _ = io::stdin().read_exact(&mut [0]);
    #[cfg(windows)]
    {
        println!("\n{}", crash::NORMAL_EXIT);
        io::stdout()
            .flush()
            .expect("unexpected return from barrier");
    }
    panic!("the supervisor must kill the host at the barrier");
}

fn kill_owner(path: &Path) {
    let mut child = Command::new(env::current_exe().expect("current test executable"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent host");
    let pipe = child.stdout.take().expect("barrier pipe");
    let (sender, receiver) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("read through EOF");
            #[cfg(windows)]
            assert_ne!(line, crash::NORMAL_EXIT);
            if line == READY {
                sender.try_send(()).expect("one committed barrier");
            }
        }
    });
    let barrier = receiver.recv_timeout(Duration::from_secs(30));
    if barrier.is_err() {
        crash::reap(&mut child);
    } else {
        crash::kill_at_barrier(&mut child);
    }
    reader.join().expect("join observer");
    barrier.expect("host reached the committed barrier");
}

fn verify(db: &Database, host: &Host, root: &Root) {
    let expected = Totals {
        claims: 3,
        operations: 6,
        receipts: 6,
        events: 7,
        ..Totals::created(4)
    };
    assert_eq!(db.totals(), expected);
    let client = host.client(1);
    let files = host.files(root);
    for (request, output, released) in [(1, 30, false), (2, 31, true)] {
        let mut create = client.create(request, 20, output);
        let receipt = host
            .service
            .receipt(client.scope, create.command.id())
            .expect("renewed grant")
            .expect("original receipt");
        let task = host.snapshot(client.scope, receipt.task);
        assert_eq!(task.is_released(), released);
        assert_eq!(task.revision().get(), if released { 3 } else { 1 });
        assert_eq!(
            files.load_metainfo(client.scope, receipt.task),
            Ok((!released).then(metainfo))
        );
        create.window = receipt.window;
        assert_eq!(
            files.create(create.clone(), &managed::targets()),
            Err(ServiceError::Storage(StoreFailure::RequestConflict))
        );
        assert_eq!(
            files.create_with_metainfo(create, &managed::targets(), &metainfo()),
            Ok(receipt)
        );
        assert_eq!(host.snapshot(client.scope, receipt.task), task);
    }
    legacy::verify(host, root);
    legacy::verify_choice(host, root);
    assert_eq!(db.totals(), expected);
}

#[test]
fn a_kill_keeps_the_live_metainfo_and_only_replay_evidence_after_release() {
    if let Some(path) = env::var_os(DATABASE) {
        commit(Path::new(&path));
    }
    let db = Database::temporary();
    db.create().close();
    let path = db.path().canonicalize().expect("database");
    let root_path = path.with_extension("files");
    ito_contracts::create_private_directory(&root_path).expect("private root");
    kill_owner(&path);
    let host = db.reopen_after_kill();
    let root = crash::register_after_kill(&root_path, host.history.profile);
    verify(&db, &host, &root);
    host.close();
    let again = db.reopen();
    verify(&db, &again, &root);
    root.close();
    again.close();
}

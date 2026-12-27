//! Each active native session holds a verified payload. Controls
//! include actual pause readback and stop must drain the pinned group.

use ito_contracts::{Client, Host, selection::verify_selection};
use ito_domain::{Binding, FileId, InstanceId, ManifestId, RequestId, Selection};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::Libtorrent;
use ito_ports::{
    acceptance::{Command, Request, Select},
    control::Progress,
    files::{FileKind, SelectionInput, Target},
};
use std::time::{Duration, Instant};

fn metadata() -> Vec<u8> {
    let mut source = b"d4:infod6:lengthi16384e4:name1:a12:piece lengthi16384e6:pieces20:".to_vec();
    // Fixed digest of 16 KiB of 'a'. Separate sessions never contact peers.
    source.extend([
        18, 255, 52, 123, 79, 39, 214, 158, 31, 50, 142, 111, 75, 85, 115, 227, 102, 110, 18, 47,
    ]);
    source.extend(b"ee");
    source
}

type Native = Libtorrent<WriteHandle>;

pub(super) fn open(host: &mut Host, client: Client, serial: u64, root: &Root) -> (Native, Binding) {
    host.session.instance = InstanceId::new(serial).expect("distinct instance");
    let base = Target {
        path: "edge".into(),
        kind: FileKind::Boundary,
    };
    let (info, _) = ito_libtorrent::sources::Metainfo::extract(&metadata()).expect("fixture");
    let receipt = host
        .files(root)
        .create_with_metainfo(
            client.create(serial, serial, serial),
            &[base],
            info.metainfo_bytes(),
        )
        .expect("managed task");
    let task = host.snapshot(client.scope, receipt.task);
    assert_eq!(task.execution().session, host.session);
    let driver = Libtorrent::new(
        host.session,
        host.history,
        task.download(),
        ManifestId::new(serial).expect("layout"),
        info.into_bytes(),
        64,
    )
    .expect("native slot");
    let attempt = host
        .delivery(&driver)
        .dispatch_files(receipt.task, root)
        .expect("dispatch");
    let bound = host.snapshot(client.scope, receipt.task);
    let binding = bound.writers().bindings().next().expect("writer");
    assert_eq!(binding.attempt, attempt);
    let start = Instant::now();
    let layout = loop {
        let observed = driver.pump(binding).expect("native startup");
        if observed.checked && observed.idle {
            break observed.manifest;
        }
        assert!(start.elapsed() < Duration::from_secs(30));
    };
    let choice = Selection::new(
        &layout,
        layout.manifest_id(),
        &[FileId::new(1).expect("slot")],
    )
    .expect("payload");
    let request = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: receipt.task,
            request: RequestId::new(100_000 + serial).expect("selection"),
            expected: bound.control_version(),
        }),
    };
    let (_, selected) = verify_selection(
        host,
        root,
        &driver,
        request,
        SelectionInput::new(binding, choice).expect("input"),
        |initial| {
            assert_eq!(initial, Progress::Uncertain);
            loop {
                let step = host.controls(&driver).drive(binding)?;
                if step != Progress::Uncertain {
                    return Ok(step);
                }
                assert!(start.elapsed() < Duration::from_secs(30));
            }
        },
    );
    driver
        .submit_piece(&selected, 0, vec![b'a'; 16384])
        .expect("write");
    while !driver.pump(binding).expect("hash").idle {
        assert!(start.elapsed() < Duration::from_secs(30));
    }
    assert_eq!(driver.have(binding, 0), Ok(true));
    (driver, binding)
}

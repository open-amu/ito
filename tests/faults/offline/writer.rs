//! Keep the real owner, original attachment and selected pins alive until SIGKILL.

use super::*;
use ito_domain::SelectionStatus;
use ito_ports::session::DriverSession;

pub(super) fn save(host: Host, path: &Path, id: TaskId, case: &str) -> ! {
    let root = Root::register(path, host.history.profile).expect("register");
    let client = host.client(1);
    let task = || host.snapshot(client.scope, id);
    let saved = host
        .files(&root)
        .load_metainfo(client.scope, id)
        .expect("owner")
        .expect("stored torrent");
    let driver = register(&host, &task(), saved.bytes(), 64);
    let (binding, manifest) = dispatch(&host, &driver, &root, client, id);
    println!("\n{}", exit::identity(host.history, driver.session()));
    let settle = || {
        wait(|| {
            let state = driver.pump(binding).expect("disk");
            assert_eq!(state.network_bytes, 0);
            (state.checked && state.idle).then_some(state)
        })
    };
    let drive = || {
        wait(|| {
            let step = host.controls(&driver).drive(binding).expect("apply");
            (!matches!(
                step,
                Progress::Uncertain | Progress::Paging | Progress::Stopping
            ))
            .then_some(step)
        })
    };
    let request = |number| Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: id,
            expected: task().control_version(),
            request: RequestId::new(number).expect("request"),
        }),
    };
    let motion = |command, paused| {
        host.service.submit(command).expect("change intent");
        assert_eq!(drive(), Progress::Applied);
        assert_eq!(settle().paused, paused);
    };
    let (_, selected, bytes) = sample(case);
    let mut choice =
        Selection::new(&manifest, manifest.manifest_id(), &[selected]).expect("select");
    let input = SelectionInput::new(binding, choice.clone()).expect("original files");
    verify_selection(&host, &root, &driver, request(2), input, |sent| {
        assert_eq!(sent, Progress::Uncertain);
        Ok(drive())
    });
    if matches!(case, "removing" | "paging") {
        removal::hold(&host, &driver, client, binding, case);
    }
    driver.submit_piece(&task(), 0, bytes).expect("first");
    assert_eq!(settle().piece, PieceState::Idle);
    assert_eq!(driver.have(binding, 0), Ok(true));
    let damage = |first| {
        let group = host.store.manifest(host.history, id).expect("base");
        let edge = path.join(group.name()).join("edge");
        let mut bytes = fs::read(&edge).expect("edge");
        assert_eq!(&bytes[..3], b"XYZ");
        assert!(bytes.ends_with(b"tail"));
        let index = if first { 0 } else { bytes.len() - 1 };
        bytes[index] ^= 1;
        fs::write(edge, bytes).expect("change one retained boundary");
    };
    let tail = || {
        driver
            .submit_piece(&task(), 1, b"aaatail".to_vec())
            .expect("tail");
        assert_eq!(settle().piece, PieceState::Idle);
        assert_eq!(driver.have(binding, 1), Ok(true));
    };
    let pending = PieceRequest {
        file: choice.files()[0],
        binding,
        selection: choice.key(),
        range: None,
        read_id: ReadId::new(1).expect("first read"),
        index: 0,
    };
    let replacing = matches!(case, "change" | "unanswered");
    if replacing {
        tail();
        let hashes = || driver.disk_stats(binding).expect("statistics").v1_hashes;
        let before = hashes();
        driver
            .request_piece(pending, 0)
            .expect("request a held piece");
        wait(|| {
            driver.pump(binding).expect("drive without polling");
            (hashes() > before).then_some(())
        });
        assert_eq!(hashes() - before, 1);
    }
    motion(client.pause(3, id, task().control_version()), true);
    if replacing {
        assert_eq!(driver.poll_piece(pending), Err(StoreFailure::StalePlan));
        if case == "unanswered" {
            let previous = host
                .checkpoints(&driver)
                .capture(binding)
                .expect("old pause");
            assert_eq!(previous.selection(), &choice);
            assert_eq!(previous.verified(), [true, true]);
        }
        damage(false);
        choice = choice
            .replace(
                choice.manifest_id(),
                choice.selection_version(),
                &[file(1), file(2)],
            )
            .expect("extend");
        let input = SelectionInput::new(binding, choice.clone()).expect("extended files");
        host.files(&root)
            .select(request(4), input)
            .expect("reserve");
        assert_eq!(
            task().selection(),
            Some(SelectionStatus::Pending(choice.key()))
        );
        host.service
            .submit(client.resume(5, id, task().control_version()))
            .expect("run");
        assert_eq!(
            host.controls(&driver).drive_selection(binding, &root),
            Ok(Progress::Uncertain)
        );
        assert_eq!(driver.poll_piece(pending), Err(StoreFailure::StalePlan));
        if case == "unanswered" {
            interruption::hold(&host, &driver, binding, &choice);
        }
        assert_eq!(drive(), Progress::Applied);
        assert_eq!(
            task().selection(),
            Some(SelectionStatus::Confirmed(choice.key()))
        );
        let checked = settle();
        assert!(checked.paused);
        assert_eq!(checked.piece, PieceState::Rejected);
        assert_eq!(driver.have(binding, 0), Ok(true));
        assert_eq!(driver.have(binding, 1), Ok(false));
        assert_eq!(drive(), Progress::Applied);
        assert!(!settle().paused);
        assert_eq!(driver.poll_piece(pending), Err(StoreFailure::Unauthorized));
        assert_eq!(
            driver.request_piece(pending, 0),
            Err(StoreFailure::Unauthorized)
        );
        motion(client.pause(6, id, task().control_version()), true);
    }
    if case == "legacy" {
        let mut actual = wait(
            || match driver.capture(host.history, binding, &choice, true) {
                Err(StoreFailure::Busy) => None,
                result => Some(result.expect("flushed")),
            },
        );
        actual.format =
            ito_ports::checkpoint::DriverFormat::new("libtorrent/2.0.16/abi8").expect("legacy");
        compatibility::save(&host, &task(), binding, &choice, actual);
        motion(client.resume(4, id, task().control_version()), false);
        tail();
        motion(client.pause(5, id, task().control_version()), true);
        damage(true);
    } else {
        host.checkpoints(&driver).capture(binding).expect("save");
    }
    let prior = host
        .store
        .checkpoint(host.history, &task())
        .expect("snapshot")
        .expect("sealed");
    assert_eq!(prior.selection(), &choice);
    assert_eq!(prior.verified(), [true, false]);
    barrier(prior.serial().get())
}

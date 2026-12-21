//! Two independent sessions contend for one scheduler, SQLite writer and
//! root. Removing a sender cannot revoke the other session or a reader pin.

use super::{
    Format, LIMIT, Libtorrent, Network, PIECE, Peers, Trial, WriteHandle, poll,
    receiver::{Receiver, Request},
    sharing::apply,
};
use crate::{
    layout,
    slots::Slot,
    targets,
    transfer::{middle, wait_for_pieces},
};
use ito_contracts::selection::verify_selection;
use ito_domain::{
    Binding, FileId, InstanceId, ManifestId, RequestId, Selection, Session, SharingGoal,
    SharingPolicy,
};
use ito_ports::{
    acceptance::{Command, EngineService, Select},
    control::Progress,
    files::{FileStore, SelectionInput},
    sharing::SharingReply,
};
use ito_runtime::{Files, SystemClock, playback::RangeStatus, scheduler::Capacity};
use std::time::{Duration, Instant};

struct Sibling {
    driver: Libtorrent<WriteHandle>,
    binding: Binding,
    peers: Peers,
    _slot: Slot,
}

impl Sibling {
    fn launch(trial: &Trial) -> Self {
        let slot = Slot::acquire();
        let host = &trial.host;
        let session = Session {
            instance: InstanceId::new(9).expect("sibling instance"),
            ..host.session
        };
        let files = Files::new(
            host.store.as_ref(),
            host.history,
            &trial.root,
            session,
            &host.scheduler,
            &SystemClock,
        );
        let receipt = files
            .create(trial.client.create(10, 2, 4), &targets())
            .expect("sibling task");
        let snapshot = || host.snapshot(trial.client.scope, receipt.task);
        let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
        let driver = peers.source().driver(
            session,
            host.history,
            snapshot().download(),
            ManifestId::new(72).expect("layout"),
            magnet,
        );
        host.delivery(&driver)
            .dispatch_files(receipt.task, &trial.root)
            .expect("second dispatch");
        let before = snapshot();
        let binding = before.writers().bindings().next().expect("second binding");
        assert_ne!(
            binding.attempt.execution.session,
            trial.binding.attempt.execution.session
        );
        let manifest = poll("sibling metadata", || match driver.pump(binding) {
            Err(crate::DriverError::Pending) => None,
            observed => {
                let now = observed.expect("metadata");
                assert_eq!(now.network_bytes, 0);
                (now.checked && now.idle).then_some(now.manifest)
            }
        });
        let ids = [1, 2, 3].map(|slot| FileId::new(slot).expect("payload"));
        let full =
            Selection::new(&manifest, manifest.manifest_id(), &ids).expect("whole selection");
        let request = ito_ports::acceptance::Request {
            scope: trial.client.scope,
            window: trial.client.window,
            command: Command::Select(Select {
                task: receipt.task,
                request: RequestId::new(11).expect("selection"),
                expected: before.control_version(),
            }),
        };
        let input = SelectionInput::new(binding, full).expect("new picker");
        let (_, selected) = verify_selection(host, &trial.root, &driver, request, input, |sent| {
            assert_eq!(sent, Progress::Uncertain);
            Ok(trial.drive_binding(&driver, binding))
        });
        driver.start_transfer(&selected).expect("sibling transfer");
        Self {
            driver,
            binding,
            peers,
            _slot: slot,
        }
    }

    fn finish(mut self, trial: &Trial, receiver: Receiver) {
        let host = &trial.host;
        let task = self.binding.attempt.execution.task;
        self.peers.publish_remaining();
        let completed = poll("second picker", || {
            let now = self
                .driver
                .pump(self.binding)
                .expect("independent transfer");
            let status = self.driver.swarm(self.binding).expect("sibling connection");
            assert!(status.upload_enabled && !status.upload_fault);
            (now.checked
                && now.idle
                && (0..34).all(|i| self.driver.have(self.binding, i) == Ok(true))
                && status.uploaded_bytes == now.network_bytes
                && status.upload_pending == 0)
                .then_some(now.network_bytes)
        });
        receiver.finish(completed);
        let group = host
            .store
            .manifest(host.history, task)
            .expect("sibling manifest");
        let root = trial.directory.parent().expect("root");
        assert_eq!(
            layout::check_complete_files(&root.join(group.name())),
            completed
        );
        let current = host.snapshot(trial.client.scope, task);
        host.service
            .submit(trial.client.remove(12, task, current.control_version()))
            .expect("retire sibling");
        assert_eq!(
            trial.drive_binding(&self.driver, self.binding),
            Progress::Drained
        );
        assert_eq!(host.files(&trial.root).release(task), Ok(true));
        self.driver.close().expect("join second instance");
        self.peers.close();
    }
}

#[test]
fn removing_a_sender_during_playback_keeps_its_claim_while_another_task_finishes() {
    let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let choice = middle(&trial, Format::V1);
    let first = trial.select(choice.clone());
    let second = Sibling::launch(&trial);
    trial
        .driver
        .start_transfer(&first)
        .expect("concurrent downloads");
    wait_for_pieces(&trial, source.initial());
    let second_driver = &second.driver;
    poll("second partial download", || {
        let observed = second_driver
            .pump(second.binding)
            .expect("sibling inventory");
        (observed.idle
            && observed.network_bytes == 2 * PIECE as u64
            && source
                .initial()
                .all(|i| second_driver.have(second.binding, i) == Ok(true)))
        .then_some(())
    });
    let policy = SharingPolicy::Always(SharingGoal::CONTINUOUS);
    apply(&trial, policy.clone(), SharingReply::Active);
    let worker = trial.host.checkpoints(second_driver);
    worker
        .configure_sharing(second.binding, policy)
        .expect("second policy");
    assert_eq!(
        worker.drive_sharing(second.binding),
        Ok(SharingReply::Active)
    );
    let task = first.execution().task;
    let files = trial.host.files(&trial.root);
    let mut reads = files
        .playback(trial.client.scope, task, choice.key(), &trial.driver)
        .expect("read group");
    let reader = reads.open(choice.files()[0]).expect("pinned reader");
    let ticket = reads
        .seek(reader, 0, 1000, Instant::now() + Duration::from_secs(60))
        .expect("missing prefix");
    assert!(matches!(reads.poll(ticket), Ok(RangeStatus::Waiting(_))));

    let first_status = || trial.driver.swarm(trial.binding).expect("first sender");
    let other_status = || second_driver.swarm(second.binding).expect("second sender");
    assert_ne!(first_status().listen_port, other_status().listen_port);
    let incoming = Receiver::launch(first_status().listen_port, Request::Complete);
    let other = Receiver::launch(other_status().listen_port, Request::Complete);
    poll("independent encrypted uploads", || {
        trial.driver.pump(trial.binding).expect("first upload");
        second_driver.pump(second.binding).expect("second upload");
        [first_status(), other_status()]
            .iter()
            .all(|now| {
                assert_eq!((now.download_limit, now.upload_limit), (LIMIT, LIMIT));
                assert!(!now.upload_fault);
                now.incoming_peers > 0 && now.uploaded_bytes == 2 * PIECE as u64
            })
            .then_some(())
    });
    assert_eq!(trial.storage.database.totals().claims, 2);
    trial.drain();
    assert_eq!(files.release(task), Ok(false));
    assert!(other_status().upload_enabled);
    drop(incoming);
    peers.close();
    second.finish(&trial, other);
    assert_eq!(trial.storage.database.totals().claims, 1);
    assert_eq!(files.release(task), Ok(false));
    reads.close().expect("withdraw and release");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
    trial.release();
}

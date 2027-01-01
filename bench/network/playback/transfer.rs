//! A separate encrypted sink maintains demand. Only a full sink can
//! be replaced. The final pause deliberately interrupts a live request.

use super::{
    DOWN, UP,
    session::{LENGTH, Trial, poll},
};
use ito_domain::{SharingGoal, SharingPolicy, Task};
use ito_libtorrent::{DiskStats, SwarmStatus};
use ito_ports::{acceptance::EngineService, control::Progress, sharing::SharingReply};
use std::time::{Duration, Instant};

fn signal(name: &str, argument: u64) {
    println!("{name} {argument}");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("supervisor");
    assert_eq!(line, "go\n");
}

pub(super) struct Transfer<'a> {
    pub(super) trial: &'a Trial,
    sinks: u64,
}

impl<'a> Transfer<'a> {
    pub(super) fn start(trial: &'a Trial, sharing: bool, task: &Task) -> Self {
        let this = Self {
            trial,
            sinks: u64::from(sharing),
        };
        let stats = this.stats();
        assert_eq!((stats.read_bytes, stats.write_bytes), (0, 0));
        trial.driver.start_transfer(task).expect("start download");
        if sharing {
            let worker = trial.host.checkpoints(&trial.driver);
            worker
                .configure_sharing(
                    trial.binding,
                    SharingPolicy::Always(SharingGoal::CONTINUOUS),
                )
                .expect("allow upload during and after download");
            let reply = poll("upload grant", || {
                let reply = worker.drive_sharing(trial.binding).expect("inspect grant");
                (reply != SharingReply::Pending).then_some(reply)
            });
            assert_eq!(reply, SharingReply::Active);
        }
        let peers = this.status();
        assert_eq!(peers.encrypted_peers, 1);
        assert_eq!(
            (peers.download_limit, peers.upload_limit),
            (Some(DOWN), Some(UP))
        );
        signal("listen", peers.listen_port.into());
        this
    }

    pub(super) fn stats(&self) -> DiskStats {
        self.trial
            .driver
            .disk_stats(self.trial.binding)
            .expect("disk counters")
    }

    fn status(&self) -> SwarmStatus {
        let status = self
            .trial
            .driver
            .swarm(self.trial.binding)
            .expect("upload readback");
        assert_eq!(status.upload_enabled, self.sinks > 0);
        assert!(!status.upload_fault && status.upload_rejected == 0);
        status
    }

    pub(super) fn download(&self, start: Instant) {
        let mut turns = 0;
        let mut overlap = 0;
        let mut peak = 0;
        let t = self.trial;
        poll("download", || {
            let snapshot = t.driver.pump(t.binding).expect("download");
            turns += 1;
            assert!(!snapshot.needs_recheck && snapshot.network_bytes <= LENGTH);
            if turns % 16 == 0 && snapshot.network_bytes < LENGTH {
                let status = self.status();
                overlap = status.uploaded_bytes;
                peak = peak.max(status.upload_pending);
            }
            if snapshot.network_bytes != LENGTH || !snapshot.checked {
                return None;
            }
            t.host
                .checkpoints(&t.driver)
                .completion(t.binding)
                .expect("picker")
                .all_verified()
                .then_some(())
        });
        let elapsed = start.elapsed().as_nanos();
        let stats = self.stats();
        assert_eq!(stats.write_bytes, LENGTH);
        assert_eq!(self.sinks > 0, overlap > 0);
        println!(
            "download {elapsed} {turns} {overlap} {peak} {} {} {} {} {} {} {}",
            stats.write_bytes,
            stats.read_bytes,
            stats.queue_peak,
            stats.jobs,
            stats.queue_ns,
            stats.throttles,
            stats.throttled_ns
        );
        signal("verified", self.status().uploaded_bytes);
    }

    // Inspect without pumping until there is a real upload outstanding. A
    // fresh sink is a separate process with an empty destination and picker.
    pub(super) fn offered(&mut self) -> SwarmStatus {
        let start = Instant::now();
        loop {
            let status = self.status();
            if self.sinks == 0 || status.upload_pending > 0 {
                return status;
            }
            if status.uploaded_bytes == self.sinks * LENGTH {
                self.sinks += 1;
                signal("replace", self.sinks);
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "missing upload demand"
            );
        }
    }

    pub(super) fn pause(mut self) {
        let t = self.trial;
        let end = self.stats();
        let status = self.status();
        println!(
            "measured {} {} {} {} {} {}",
            status.uploaded_bytes,
            end.upload_hits,
            end.upload_misses,
            end.upload_bytes,
            end.queue_peak,
            end.read_bytes
        );
        if self.sinks > 0 {
            poll("complete receiver", || {
                t.driver.pump(t.binding).expect("upload");
                let status = self.status();
                (status.uploaded_bytes == self.sinks * LENGTH && status.upload_pending == 0)
                    .then_some(())
            });
            signal("replace", self.sinks + 1);
            self.sinks += 1;
        }
        let task = t.task();
        let request = t
            .client
            .pause(3, task.execution().task, task.control_version());
        let queued = self.offered().upload_pending;
        let start = Instant::now();
        t.host.service.submit(request).expect("accept pause");
        let accepted = start.elapsed().as_nanos();
        assert_eq!(t.control(), Progress::Applied);
        let applied = start.elapsed().as_nanos();
        let status = t.driver.swarm(t.binding).expect("paused readback");
        assert!(!status.upload_enabled && status.upload_pending == 0);
        assert_eq!(t.task().writers().binding_paused(t.binding), Some(true));
        assert_eq!(self.stats().queued, 0);
        println!("paused {accepted} {applied} {queued}");
    }
}

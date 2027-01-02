//! The optional control run never pumps until its owner alone has verified
//! every piece, and again until it alone has served the complete upload.

use super::{LENGTH, MIB, RATE, Trial, poll};
use ito_domain::{SharingGoal, SharingPolicy, Task};
use ito_ports::sharing::SharingReply;
use std::time::{Duration, Instant};

// Leave the owner to its disk while waiting without a pump.
const PATIENCE: Duration = Duration::from_millis(1);

fn command() -> String {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("supervisor");
    line.trim().into()
}

impl Trial {
    pub(super) fn transfer(&self, task: &Task, count: u32) {
        let status = self.driver.swarm(self.binding).expect("swarm");
        assert_eq!(status.encrypted_peers, 1);
        assert_eq!(
            (status.download_limit, status.upload_limit),
            (Some(RATE), Some(RATE))
        );
        assert!(!status.upload_enabled && status.listen_port > 0);
        println!("ready {}", status.listen_port);

        let hold = match command().as_str() {
            "hold" => true,
            "go" => false,
            _ => panic!("unexpected transfer command"),
        };
        let start = Instant::now();
        self.driver.start_transfer(task).expect("grant");
        if hold {
            assert_eq!(command(), "check");
            let verified = poll("download without pump", || {
                let verified = (0..count)
                    .filter(|&piece| {
                        self.driver
                            .have(self.binding, piece)
                            .expect("possession without pump")
                    })
                    .count();
                std::thread::sleep(PATIENCE);
                (verified == count as usize).then_some(verified)
            });
            println!("held {verified}");
            assert_eq!(command(), "pump");
        }
        let mut first = None;
        let mut four_mib = None;
        let mut turns = 0u64;
        poll("download", || {
            turns += 1;
            let sample = self.driver.pump(self.binding).expect("pump");
            assert!(!sample.needs_recheck && sample.network_bytes <= LENGTH);
            if sample.network_bytes > 0 {
                let now = start.elapsed().as_micros();
                first.get_or_insert(now);
                if sample.network_bytes >= 4 * u64::from(MIB) {
                    four_mib.get_or_insert(now);
                }
            }
            if !sample.checked || sample.network_bytes != LENGTH || !sample.idle {
                return None;
            }
            (0..count)
                .all(|piece| self.driver.have(self.binding, piece).expect("verified"))
                .then_some(())
        });
        println!(
            "received {LENGTH} {} {} {} {turns}",
            start.elapsed().as_micros(),
            first.expect("positive payload"),
            four_mib.expect("first four MiB")
        );
        // The previous sender is gone before a fresh, independent receiver
        // connects. A verified full picker is required for this policy.
        assert_eq!(command(), "seed");
        let worker = self.host.checkpoints(&self.driver);
        assert!(
            worker
                .completion(self.binding)
                .expect("completion")
                .all_verified()
        );
        worker
            .configure_sharing(self.binding, SharingPolicy::Seed(SharingGoal::CONTINUOUS))
            .expect("policy");
        let reply = poll("sharing", || {
            let reply = worker.drive_sharing(self.binding).expect("authorize");
            (reply != SharingReply::Pending).then_some(reply)
        });
        assert_eq!(reply, SharingReply::Active);
        println!("sharing");
        self.serve(hold);
    }

    fn serve(&self, hold: bool) {
        // The receiver has already fetched metadata. Exclude its start-up
        // from the count of pump calls needed for a full upload.
        let action = command();
        if action == "passes" {
            assert!(!hold);
            return self.seed_passes();
        }
        assert_eq!(action, "serve");
        if hold {
            let served = poll("upload without pump", || {
                let status = self.driver.swarm(self.binding).expect("readback");
                assert!(!status.upload_fault && status.upload_enabled);
                assert!(status.uploaded_bytes <= LENGTH);
                std::thread::sleep(PATIENCE);
                (status.uploaded_bytes == LENGTH && status.upload_pending == 0)
                    .then_some(status.uploaded_bytes)
            });
            println!("served {served}");
            assert_eq!(command(), "pump");
        }
        let mut turns = 0u64;
        poll("upload", || {
            turns += 1;
            self.driver.pump(self.binding).expect("disk");
            let status = self.driver.swarm(self.binding).expect("upload");
            assert!(!status.upload_fault && status.upload_enabled);
            assert!(status.uploaded_bytes <= LENGTH);
            (status.uploaded_bytes == LENGTH && status.upload_pending == 0).then_some(())
        });
        assert_eq!(command(), "finish");
        println!("sent {LENGTH} {turns}");
    }

    // Each fresh receiver is authorized by the existing continuous grant.
    // Wait on the pipe between passes so an idle candidate cannot busy-poll.
    fn seed_passes(&self) {
        let mut sent = 0u64;
        let mut before = self.driver.disk_stats(self.binding).expect("statistics");
        println!("waiting");
        loop {
            let request = command();
            if request == "finish" {
                let status = self.driver.swarm(self.binding).expect("final counter");
                assert!(!status.upload_fault && status.upload_enabled);
                assert!(sent > 0 && status.upload_pending == 0 && status.uploaded_bytes == sent);
                assert_eq!(status.upload_rejected, 0);
                println!("sent {sent}");
                return;
            }
            let copies = match request.as_str() {
                "serve" => 1,
                "serve-2" => 2,
                "serve-4" => 4,
                "serve-8" => 8,
                _ => panic!("unexpected receiver count"),
            };
            sent = sent.checked_add(copies * LENGTH).expect("total");
            assert!(sent <= 32 * LENGTH);
            let mut turns = 0u64;
            poll("serving a fresh receiver", || {
                turns = turns.checked_add(1).expect("pump count");
                self.driver.pump(self.binding).expect("disk");
                let status = self.driver.swarm(self.binding).expect("upload");
                assert!(!status.upload_fault && status.upload_enabled);
                assert!(status.uploaded_bytes <= sent);
                (status.uploaded_bytes == sent && status.upload_pending == 0).then_some(())
            });
            let after = self.driver.disk_stats(self.binding).expect("statistics");
            println!(
                "pass {sent} {turns} {} {} {} {} {}",
                after.jobs.checked_sub(before.jobs).expect("jobs"),
                after.queue_ns.checked_sub(before.queue_ns).expect("queue"),
                after
                    .upload_hits
                    .checked_sub(before.upload_hits)
                    .expect("hits"),
                after
                    .upload_misses
                    .checked_sub(before.upload_misses)
                    .expect("misses"),
                after
                    .upload_bytes
                    .checked_sub(before.upload_bytes)
                    .expect("bytes"),
            );
            before = after;
        }
    }
}

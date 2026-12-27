//! Keep all file boundaries piece-aligned. The smaller selection still needs
//! enough time for two live checkpoints and playback after the second.

use super::{MIB, Timed, Trial};
use ito_domain::Selection;
use ito_ports::{checkpoint::CheckpointStore, files::Payload};

pub(super) struct Layout {
    pub(super) count: usize,
    pub(super) bytes: u64,
    pub(super) download: u32,
}

impl Layout {
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Self {
        let (count, file_mib): (usize, u64) = match args.next() {
            None => (1, 4096),
            Some(count) => {
                let count = count.parse().expect("file count");
                assert!((2..=256).contains(&count));
                let size = args.next().expect("file size").parse().expect("MiB");
                (count, size)
            }
        };
        assert!(args.next().is_none());
        let download = match file_mib.checked_mul(count as u64) {
            Some(4096) => 56 * MIB,
            Some(1792) => 24 * MIB,
            _ => panic!("unsupported checkpoint size"),
        };
        let bytes = file_mib.checked_mul(u64::from(MIB)).expect("file bytes");
        Self {
            count,
            bytes,
            download,
        }
    }

    pub(super) fn total(&self) -> u64 {
        self.bytes.checked_mul(self.count as u64).expect("length")
    }

    // Only the private supervisor receives object tokens. It hashes the
    // closed files in manifest order and discards the mapping before export.
    pub(super) fn report(&self, trial: &Trial<Timed>, expected: &Selection) {
        if self.count == 1 {
            return;
        }
        let (choice, base, payloads) = trial
            .host
            .store
            .group(trial.host.history, &trial.task())
            .expect("payload mapping");
        assert_eq!(&choice, expected);
        assert_eq!(choice.files().len(), self.count);
        assert_eq!(payloads.len(), self.count);
        Payload::check_group(&base, &payloads).expect("payload identities");
        for (index, payload) in payloads.iter().enumerate() {
            let file_id = payload.file_id.get();
            assert_eq!(file_id, index as u64 + 1);
            assert_eq!(payload.file_id, choice.files()[index]);
            let token = payload.artifact.identity.get();
            println!("payload {file_id} {} {}", token >> 64, token as u64);
        }
    }
}

//! A maximum loopback roster serves disjoint 4 MiB pieces. This exercises
//! real picker and socket progress. The disk test fixes the exact queue peak.

use super::{Libtorrent, LoopbackSwarm, Seed, Trial, poll};
use crate::{DriverError, layout, transfer::wait_for_pieces};
use ito_domain::{BindingId, FileId, Selection};
use std::{fs::File, io::Read, path::Path};

const WIDTH: u64 = 4 << 20;
const LENGTH: u64 = 16 * WIDTH;
const RATE: u32 = 512 << 20;

fn choose(trial: &Trial) -> Selection {
    let manifest = poll("burst metadata", || {
        let observed = match trial.driver.pump(trial.binding) {
            Err(DriverError::Pending) => return None,
            result => result.expect("discovery"),
        };
        assert!(!observed.transferring);
        assert_eq!(observed.network_bytes, 0);
        (observed.checked && observed.idle).then_some(observed.manifest)
    });
    assert_eq!(manifest.piece_length(), WIDTH);
    assert_eq!((manifest.slot_count(), manifest.total_bytes()), (1, LENGTH));
    let target = FileId::new(1).expect("single file");
    Selection::new(&manifest, manifest.manifest_id(), &[target]).expect("entire sample")
}

fn verify(directory: &Path) {
    let mut file = File::open(&layout::payloads(directory, 1)[0]).expect("received file");
    assert_eq!(file.metadata().expect("payload").len(), LENGTH);
    // Derive the throughput fixture pattern without access to its source directory.
    let mut block = [0; 16 * 1024];
    for base in (0..LENGTH as usize).step_by(block.len()) {
        file.read_exact(&mut block).expect("complete block");
        for (offset, &byte) in block.iter().enumerate() {
            let pos = base + offset;
            let expected = (pos + (pos >> 8) + (pos >> 16) + (pos >> 24)) % 251;
            assert_eq!(usize::from(byte), expected, "payload at {pos}");
        }
    }
}

#[test]
fn eight_encrypted_sources_finish_after_the_host_withholds_disk_service() {
    let (mut seeds, ports, magnet) = Seed::burst();
    let swarm = LoopbackSwarm::new(&ports, RATE, RATE).expect("eight distinct listeners");
    let trial = Trial::attach(|session, history, download, manifest| {
        Libtorrent::from_swarm(session, history, download, manifest, magnet, swarm, 256)
            .expect("encrypted swarm")
    });
    let task = trial.select(choose(&trial));
    poll("all eight encrypted handshakes", || {
        let status = trial.driver.swarm(trial.binding).expect("swarm");
        assert_eq!(status.incoming_peers, 0);
        (status.encrypted_peers == 8).then_some(())
    });
    assert_eq!(seeds.uploads(), [0; 8]);
    layout::check_empty(&trial.directory, 1);

    let snapshot = || {
        trial
            .driver
            .transfer_snapshot(trial.binding)
            .expect("snapshot")
    };
    let initial = snapshot().swarm;
    assert_eq!(initial.accepted_bytes, 0);
    assert_eq!(initial.plaintext_peers, 0);
    assert_eq!(initial.encrypted_peers, 8);
    trial.driver.start_transfer(&task).expect("payload grant");
    // No pump or sleep until every sender has put payload on the wire.
    poll("eight active senders", || {
        let sent = seeds.uploads();
        sent.iter().all(|&n| n >= 16 * 1024).then_some(())
    });
    let before = trial.driver.owner_turns(trial.binding).expect("accounting");
    let mut other = trial.binding;
    other.id = BindingId::new(other.id.get() + 1).expect("foreign binding");
    assert_eq!(
        trial.driver.transfer_snapshot(other),
        Err(DriverError::Unauthorized)
    );
    let pending = snapshot();
    assert_eq!(pending.turns, before);
    assert_eq!(trial.driver.owner_turns(trial.binding), Ok(before));
    assert_eq!(pending.swarm.accepted_bytes, 0);
    assert_eq!(pending.disk.write_bytes, 0);
    layout::check_empty(&trial.directory, 1);
    for index in 0..16 {
        assert_eq!(trial.driver.have(trial.binding, index), Ok(false));
    }
    let complete = wait_for_pieces(&trial, 0..16);
    assert_eq!(complete.network_bytes, LENGTH);
    let finished = snapshot();
    assert_eq!(finished.swarm.accepted_bytes, LENGTH);
    assert_eq!(finished.disk.write_bytes, LENGTH);
    assert!(!complete.needs_recheck);
    poll("final sender counters", || {
        let sent = seeds.uploads();
        assert!(sent.iter().all(|&n| n <= 2 * WIDTH));
        (sent == [2 * WIDTH; 8]).then_some(())
    });
    verify(&trial.directory);
    trial.retire();
    seeds.close();
}

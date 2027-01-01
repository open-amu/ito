//! The peer list observes a running encrypted transfer only. Neither a
//! stale task nor holding a prior sample can keep its connections alive.

use super::{Format, Network, Peers, Source, poll};
use crate::{
    DriverError,
    transfer::{middle, wait_for_pieces},
};

#[test]
fn completed_handshakes_are_visible_only_during_the_selected_transfer() {
    let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let Source::Tracked {
        primary,
        other: Some(second),
        ..
    } = source
    else {
        panic!("expected two encrypted seeds");
    };
    let trial = source.trial(magnet);
    let driver = &trial.driver;
    let prior = trial.task();
    let task = trial.select(middle(&trial, Format::V1));
    source.check_encryption(&trial);
    assert_eq!(
        driver.connected_peers(&task, None),
        Err(DriverError::Pending)
    );
    driver.start_transfer(&task).expect("start");
    wait_for_pieces(&trial, source.initial());
    assert_eq!(
        driver.connected_peers(&prior, None),
        Err(DriverError::Unauthorized)
    );
    let rows = poll("two peers advertising disjoint pieces", || {
        let rows = driver
            .connected_peers(&task, None)
            .expect("active transfer");
        (rows.len() == 2 && rows.iter().all(|row| row.progress_ppm > 0)).then_some(rows)
    });
    for port in [primary, second] {
        let row = rows
            .iter()
            .find(|row| row.address.port() == port)
            .expect("authorized seed");
        assert!(row.address.ip().is_loopback());
        assert!(row.progress_ppm < 1_000_000);
        assert_eq!(row.upload_bytes_per_second, 0);
        assert!(row.client.len() <= 64);
        assert!(format!("{row:?}") == "ConnectedPeer { .. }");
    }
    assert_eq!(trial.task(), task);
    let paused = trial.motion(
        trial
            .client
            .pause(3, task.execution().task, task.control_version()),
        true,
    );
    assert_eq!(
        driver.connected_peers(&paused, None),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(
        driver.connected_peers(&task, None),
        Err(DriverError::Pending)
    );
    trial.drain();
    assert_eq!(
        driver.connected_peers(&task, None),
        Err(DriverError::Closed)
    );
    trial.release();
    peers.close();
}

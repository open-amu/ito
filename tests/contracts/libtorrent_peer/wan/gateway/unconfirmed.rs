//! An external cleanup failure must neither leave a local writer running
//! nor allow the host to publish a clean shutdown.

use super::*;
use ito_ports::{
    checkpoint::CheckpointDriver, network::NetworkHold, shutdown::ShutdownDriver,
    store::StoreFailure,
};

#[test]
fn isolated_wan_unconfirmed_deletion_blocks_grants_without_trapping_pause_or_removal() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    for pause in [true, false] {
        let mut gateway = Gateway::bind();
        let (storage, id) = profile::create(&[]);
        let t = gateway.open(&storage, id);
        let action = t
            .host
            .store
            .network_status(t.host.history, t.binding)
            .expect("status")
            .latest
            .expect("mapping")
            .action;
        thread::scope(|scope| {
            scope.spawn(|| {
                gateway.exchange(TCP, true, false);
                gateway.exchange(UDP, true, true);
            });
            if pause {
                let paused = t.motion(t.client.pause(3, id, t.task().control_version()), true);
                let resumed = t.motion(t.client.resume(4, id, paused.control_version()), false);
                let hold = t.driver.network_hold(t.binding).expect("hold");
                assert_eq!(hold.retry_after(), None);
                assert_eq!(hold, NetworkHold::ListenerCleanupFailed);
                assert!(matches!(
                    t.driver.inspect_network(&action),
                    NetworkInspection::Inconsistent
                ));
                assert_eq!(
                    t.driver.start_transfer(&resumed),
                    Err(DriverError::Unauthorized)
                );
                assert_eq!(t.driver.network_hold(t.binding), Some(hold));
            }
            let remove = t.client.remove(99, id, t.task().control_version());
            t.host.service.submit(remove).expect("remove");
            assert_eq!(t.drive(), Progress::Drained);
        });
        assert_eq!(t.host.files(&t.root).release(id), Ok(true));
        assert_eq!(t.driver.close(), Err(DriverError::Native));
    }
    eprintln!("ITO_LINK mapping_pause=passed");
}

#[test]
fn isolated_wan_a_local_flush_cannot_replace_a_missing_gateway_receipt() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let mut gateway = Gateway::bind();
    let (storage, id) = profile::create(&[]);
    let t = gateway.open(&storage, id);
    let history = t.host.history;
    let manifest = t.driver.pump(t.binding).expect("layout").manifest;
    let choice = Selection::new(
        &manifest,
        manifest.manifest_id(),
        &[ito_domain::FileId::new(1).expect("file")],
    )
    .expect("selection");
    thread::scope(|scope| {
        scope.spawn(|| {
            gateway.exchange(TCP, true, true);
            gateway.exchange(UDP, true, false);
        });
        poll("final pause", || {
            t.driver
                .pause_for_shutdown(history, t.binding)
                .expect("local fence")
                .then_some(())
        });
    });
    t.driver
        .capture(history, t.binding, &choice, true)
        .expect("local flush");
    let result = poll("final close", || {
        match t.driver.close_writer(history, t.binding) {
            Err(StoreFailure::Busy) => None,
            outcome => Some(outcome),
        }
    });
    assert_eq!(result, Err(StoreFailure::Unavailable));
    assert_eq!(t.driver.close(), Err(DriverError::Native));
    eprintln!("ITO_LINK mapping_flush=passed");
}

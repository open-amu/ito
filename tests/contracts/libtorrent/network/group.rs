//! Two managed sessions share the same SQLite publication barrier. No
//! native session can use a wider connection limit while its peer owes proof.

use super::*;
use ito_domain::{InstanceId, Session};
use ito_runtime::Files;

pub(super) fn sibling(t: &Trial) -> (Driver, Binding) {
    let (driver, binding, _) =
        dispatch_sibling(t, |host, task, bytes| register(host, task, bytes, 64));
    (driver, binding)
}

pub(super) fn dispatch_sibling(
    t: &Trial,
    register: impl FnOnce(&Host, &Task, &[u8]) -> Driver,
) -> (Driver, Binding, FileManifest) {
    let session = Session {
        instance: InstanceId::new(9).expect("distinct instance"),
        ..t.host.session
    };
    let files = Files::new(
        t.host.store.as_ref(),
        t.host.history,
        &t.root,
        session,
        &t.host.scheduler,
    );
    let (info, _) =
        ito_libtorrent::sources::Metainfo::extract(&pieces::metadata()).expect("fixture");
    let task = files
        .create_with_metainfo(t.client.create(10, 4, 5), &targets(), info.metainfo_bytes())
        .expect("second task")
        .task;
    let ready = t.host.snapshot(t.client.scope, task);
    assert_eq!(ready.execution().session, session);
    let driver = register(&t.host, &ready, info.metainfo_bytes().bytes());
    let (binding, manifest) = dispatch(&t.host, &driver, &t.root, t.client, task);
    (driver, binding, manifest)
}

#[test]
fn a_second_writer_holds_back_the_first_writers_native_limits_until_both_are_prepared() {
    let t = Trial::new(pieces::metadata(), 64);
    let (other, second) = sibling(&t);
    let host = &t.host;
    let mut overlap = CLOSED;
    for ceiling in [tcp(4, 32768, 4096), tcp(8, 65536, 8192)] {
        let policy = configure(host, ceiling);
        let first = verify(host, &t.driver, t.binding, &policy, Restricted(overlap));
        assert_eq!(first.stage, NetworkStage::Prepare(overlap));
        assert_eq!(first.effective().settings(), ceiling);
        assert!(
            !host
                .store
                .network_status(host.history, t.binding)
                .expect("blocked")
                .settled
        );
        let peer = verify(host, &other, second, &policy, Prepared(overlap));
        observed(&t.driver, &first, overlap);
        let full = verify(host, &t.driver, t.binding, &policy, Ready(ceiling));
        assert_eq!(full.stage, NetworkStage::Activate(first.sequence));
        observed(&other, &peer, overlap);
        let full = verify(host, &other, second, &policy, Ready(ceiling));
        assert_eq!(full.stage, NetworkStage::Activate(peer.sequence));
        overlap = ceiling;
    }

    let closed = configure(host, CLOSED);
    verify(host, &t.driver, t.binding, &closed, Restricted(CLOSED));
    verify(host, &other, second, &closed, Ready(CLOSED));
    assert_eq!(other.pump(second).expect("other session").network_bytes, 0);
    assert_eq!(t.settle().network_bytes, 0);
    other.close().expect("close second");
    t.driver.close().expect("close first");
}

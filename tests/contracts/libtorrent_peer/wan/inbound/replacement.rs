//! Only a settled closure can move this listener. A v4 prefix and a v6
//! suffix must belong to one writer with no intervening recheck.

#[path = "replacement/sockets.rs"]
mod sockets;

use super::*;
use ito_domain::BindingId;
use ito_ports::{network::NetworkAction, store::StoreEpoch};

#[test]
fn isolated_wan_a_closed_listener_moves_to_ipv6_without_rechecking_the_writer() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let first = port();
    let (storage, id) = profile::create(&[]);
    let t = profile::attach_with(
        &storage.database.path(),
        storage._workspace.path(),
        id,
        |d| d.with_listener(listener(first, "prefix4")).expect("pin"),
    );
    let initial = t.task();
    let stats = || t.driver.disk_stats(t.binding).expect("same writer");
    assert_eq!(stats().write_bytes, 0);
    pending_activation(&t);
    let prefix = connect(&t, first, "prefix4", 0);
    let second = port();
    assert_ne!(first, second);
    let next = listener(second, "tail6");
    let replace = |proof: &NetworkAction| t.driver.replace_listener(proof, Some(next.clone()));
    let live = cut::action(&t);
    assert!(replace(&live).is_err());
    // The seed was started before accept. The observer starts afterwards
    // and stays alive across closure and reuse of the old endpoint.
    let mut probe = Reads::start();
    sockets::exclusive(first, prefix.0.id(), probe.0.id());
    prefix.deliver(&t, "first four block requests");
    let held = transfer::wait_for_pieces(&t, 0..4);
    assert_eq!(held.network_bytes, 4 * 16384);
    let before = stats();
    assert_eq!(before.write_bytes, held.network_bytes);
    let payload = &layout::payloads(&t.directory, 1)[0];
    probe.watch(payload);

    apply(&t, false, permissions("prefix4"));
    let closed = cut::action(&t);
    assert!(closed.sequence > live.sequence && !closed.needs_activation());
    assert_eq!(closed.settings(), NetworkSettings::CLOSED);
    inspect(&t, false, NetworkConnections::default());
    let _tcp = TcpListener::bind((LOCAL, first)).expect("old TCP available");
    let _udp = UdpSocket::bind((LOCAL, first)).expect("old UDP available");
    let mut foreign = closed.clone();
    foreign.binding.id = BindingId::new(t.binding.id.get() + 1).expect("foreign binding");
    assert!(replace(&foreign).is_err());
    let mut other = closed.clone();
    other.history.epoch = StoreEpoch::new(closed.history.epoch.get() + 1).expect("other history");
    assert!(replace(&other).is_err());
    assert_eq!(replace(&closed), Ok(()));
    assert_eq!(replace(&closed), Ok(()));
    assert!(t.driver.replace_listener(&closed, None).is_err());
    assert_eq!(replace(&closed), Ok(()));
    inspect(&t, false, NetworkConnections::default());
    assert!(TcpListener::bind((LOCAL6, second)).is_ok());
    assert!(UdpSocket::bind((LOCAL6, second)).is_ok());

    let tail = connect(&t, second, "tail6", 0);
    let active = cut::action(&t);
    assert!(active.sequence > closed.sequence);
    assert_eq!(active.binding, live.binding);
    assert!(replace(&closed).is_err());
    let current = t.task();
    assert_eq!(current.execution(), initial.execution());
    assert_eq!(current.confirmed_selection(), initial.confirmed_selection());
    assert_eq!(
        current.writers().bindings().collect::<Vec<_>>(),
        [t.binding]
    );
    let retained = transfer::wait_for_pieces(&t, 0..4);
    assert!(!retained.needs_recheck && retained.checked);
    assert_eq!(retained.network_bytes, held.network_bytes);
    let after = stats();
    assert_eq!(after.read_requests, before.read_requests);
    assert_eq!(after.read_bytes, before.read_bytes);
    assert_eq!(after.write_bytes, before.write_bytes);
    probe.finish();

    tail.deliver(&t, "last twelve block requests");
    let complete = transfer::wait_for_pieces(&t, 0..16);
    assert_eq!(complete.network_bytes, 16 * 16384);
    assert_eq!(stats().write_bytes, complete.network_bytes);
    assert_eq!(std::fs::read(payload).expect("payload"), peer::payload());
    apply(&t, false, permissions("tail6"));
    let final_close = cut::action(&t);
    assert!(final_close.sequence > active.sequence);
    assert!(replace(&closed).is_err());
    assert_eq!(t.driver.replace_listener(&final_close, None), Ok(()));
    assert_eq!(t.driver.replace_listener(&final_close, None), Ok(()));
    let static_caps = t.driver.network_capabilities().expect("registration");
    assert!(static_caps.contains(Listen));
    assert!(
        !t.driver
            .route_ceiling(NetworkSettings::CLOSED)
            .contains(Listen)
    );
    inspect(&t, false, NetworkConnections::default());
    assert!(UdpSocket::bind((LOCAL6, second)).is_ok());
    t.driver.close().expect("close");
    eprintln!("ITO_LINK listener_replacement=passed");
}

// Drive a genuine, observed closed preparation which already owes a
// widening. It cannot serve as a standalone replacement barrier.
fn pending_activation(t: &Trial<()>) {
    let worker = t.host.network().with_drivers(&t.driver);
    let settings = NetworkSettings::new(
        permissions("prefix4"),
        NetworkLimits::new(Some(4), Some(2_000_000), Some(1_000_000)).expect("limits"),
    )
    .expect("policy");
    let policy = worker
        .configure(
            &worker.policy().expect("current"),
            settings,
            Default::default(),
        )
        .expect("configure");
    let all = NetworkCapabilities::ALL;
    let context = NetworkContext {
        build: all,
        user: all,
        source: all,
        driver: t.driver.network_capabilities().expect("driver"),
        probe: all,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    };
    poll("closed preparation", || {
        let target = worker.prepare(&policy, t.binding).expect("target");
        match worker.drive(&target, context).expect("readback") {
            NetworkProgress::Pending(_) => None,
            observed => {
                assert_eq!(observed, NetworkProgress::Prepared(NetworkSettings::CLOSED));
                Some(())
            }
        }
    });
    let pending = cut::action(t);
    assert!(pending.needs_activation());
    assert_eq!(pending.settings(), NetworkSettings::CLOSED);
    assert!(t.driver.replace_listener(&pending, None).is_err());
}

// The native counters omit direct restart reads by the Rust owner. Watch
// the same payload inode, including page-cache hits, across the entire gap.
struct Reads(Child);

impl Reads {
    fn start() -> Self {
        let mut child = Self(
            Command::new("python3")
                .args(["-I", "-B", "-c", include_str!("reads.py")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("read observer"),
        );
        child.signal(b'F');
        child
    }

    fn watch(&mut self, payload: &std::path::Path) {
        let input = self.0.stdin.as_mut().expect("control");
        let name = payload.as_os_str().as_encoded_bytes();
        let size = u32::try_from(name.len()).expect("path length");
        input.write_all(&size.to_be_bytes()).expect("length");
        input.write_all(name).expect("watch");
        self.signal(b'R');
    }

    fn signal(&mut self, expected: u8) {
        let mut ready = [0];
        self.0
            .stdout
            .as_mut()
            .expect("barrier")
            .read_exact(&mut ready)
            .expect("observer signal");
        assert_eq!(ready, [expected]);
    }

    fn finish(mut self) {
        self.0
            .stdin
            .take()
            .expect("gate")
            .write_all(b"E")
            .expect("collect");
        assert!(self.0.wait().expect("read count").success());
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

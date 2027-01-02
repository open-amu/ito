//! No tracker, candidate or outbound permission. Observe every writer in
//! the same list, then check both transports at every reported position.

use super::*;
use ito_profile::{Filter, ListUpdate, TaskView};

const DOWNLOADS: usize = ito_domain::Session::MAX_DOWNLOADS.get() as usize;
type Tasks = [AddReceipt; DOWNLOADS];

#[test]
fn isolated_wan_managed_ports_survive_a_reopen_without_inheriting_the_grant() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slots = std::array::from_fn::<_, DOWNLOADS, _>(|_| slots::Slot::acquire());
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = options(&db, &root);
    let host = ManagedProfile::create(options.clone()).expect("create");
    let options = options.expected(host.profile_id());
    let app = client(&host);
    let tasks = std::array::from_fn(|_| add(&app, &peer::metainfo()));
    unconfirmed(&app, &tasks);
    let ports = confirm(&host, &app, &tasks, None);
    let first = ports[0].checked_sub(1).expect("reserved position");
    assert!(first >= 20_000 && ports[DOWNLOADS - 1] <= 32_000);
    assert!(ports.windows(2).all(|pair| pair[0] + 1 == pair[1]));
    vacant(first);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    released(first, &ports);

    // Reuse the profile's default block. A writer need not reacquire
    // its own old position. A foreign listener must affect just one slot.
    for conflict in [None, Some(ports[DOWNLOADS / 2])] {
        let next = ManagedProfile::open(options.clone()).expect("reopen");
        let current = client(&next);
        unconfirmed(&current, &tasks);
        released(first, &ports);
        let holder = conflict.map(|port| {
            let socket = TcpListener::bind((LOCAL, port)).expect("occupy one port");
            socket.set_nonblocking(true).expect("observe queue");
            socket
        });
        let expected: Vec<_> = ports
            .iter()
            .copied()
            .filter(|&port| Some(port) != conflict)
            .collect();
        assert_eq!(confirm(&next, &current, &tasks, conflict), expected);
        vacant(first);
        assert_eq!(next.shutdown(WAIT), Ok(ShutdownState::Clean));
        if let Some(socket) = holder {
            assert!(matches!(socket.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
        }
        released(first, &ports);
    }
    eprintln!("ITO_LINK managed_ports=passed");
}

fn released(first: u16, ports: &[u16]) {
    vacant(first);
    for &port in ports {
        vacant(port);
    }
}

fn rows(app: &ProfileClient, tasks: &Tasks) -> Vec<TaskView> {
    let list = app
        .subscribe(Filter::All)
        .expect("subscribe to every writer");
    let rows = list
        .next(Duration::ZERO)
        .expect("baseline")
        .and_then(|update| match update {
            ListUpdate::Full(rows) => Some(rows),
            ListUpdate::Changed(_) => None,
        })
        .expect("first delivery is a full list");
    assert_eq!(rows.len(), DOWNLOADS);
    for receipt in tasks {
        let view = rows
            .iter()
            .find(|row| row.record.task == receipt.task)
            .expect("visible task");
        assert_eq!(view.record.control_version, receipt.control_version);
    }
    rows
}

fn unconfirmed(app: &ProfileClient, tasks: &Tasks) {
    for &receipt in tasks {
        ready(app, receipt);
    }
    for row in rows(app, tasks) {
        assert_eq!(row.status.listening, Listening::Off);
        assert!(row.status.network.is_none());
    }
}

fn confirm(
    host: &ManagedProfile,
    app: &ProfileClient,
    tasks: &Tasks,
    conflict: Option<u16>,
) -> Vec<u16> {
    let caps = [Listen, Utp].into();
    let settings = NetworkSettings::new(
        caps,
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("incoming only");
    host.configure_network(settings, Default::default())
        .expect("new confirmation");
    let ports = poll("all listeners in one managed snapshot", || {
        let mut ports = Vec::with_capacity(DOWNLOADS);
        let mut refused = 0;
        for row in rows(app, tasks) {
            match row.status.listening {
                Listening::Active { port, utp, mapping } => {
                    assert!(utp);
                    assert_eq!(mapping, Mapping::Off);
                    assert_ne!(Some(port), conflict);
                    let review = row.status.network.expect("reviewed listener");
                    assert_eq!(review.settings().capabilities(), caps);
                    ports.push(port);
                }
                Listening::PortUnavailable => refused += 1,
                _ => return None,
            }
        }
        assert_eq!(refused, usize::from(conflict.is_some()));
        ports.sort_unstable();
        Some(ports)
    });
    for &port in &ports {
        assert_eq!(
            TcpListener::bind((LOCAL, port))
                .expect_err("TCP held by writer")
                .kind(),
            ErrorKind::AddrInUse
        );
        assert_eq!(
            UdpSocket::bind((LOCAL, port))
                .expect_err("UDP held by writer")
                .kind(),
            ErrorKind::AddrInUse
        );
    }
    if let Some(port) = conflict {
        assert!(UdpSocket::bind((LOCAL, port)).is_ok());
    }
    ports
}

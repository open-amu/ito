//! A listener belongs to one confirmed writer. Tie its advertised port to
//! actual incoming traffic and prove that a collision leaves TCP usable.

#[path = "listening/slots.rs"]
mod block;
#[path = "listening/capacity.rs"]
mod capacity;
#[path = "listening/mapping.rs"]
mod mapping;
#[path = "listening/wire.rs"]
mod wire;

use super::{super::tls::Dns, *};
use ito_domain::NetworkCapability::{HttpsTracker, Listen, Utp};
use ito_profile::{Listening, Mapping};
use std::{
    io::{ErrorKind, Read},
    net::{TcpListener, UdpSocket},
    sync::atomic::Ordering,
};

const LOCAL: &str = "11.0.0.1";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Tcp,
    Utp,
    Outgoing,
    Private,
}

#[test]
fn isolated_wan_managed_listener_advertises_only_a_bound_port_and_survives_a_collision() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    for route in [Route::Tcp, Route::Utp, Route::Outgoing] {
        exercise(route);
    }
    eprintln!("ITO_LINK managed_listener=passed");
}

#[test]
fn a_private_listener_only_advertises_to_the_current_site() {
    if std::env::var("ITO_WAN_TLS_CASE").as_deref() != Ok("private_listener") {
        return;
    }
    assert!(isolated());
    assert!(std::env::var_os("SSL_CERT_FILE").is_some());
    exercise(Route::Private);
}

fn vacant(port: u16) {
    let _tcp = TcpListener::bind((LOCAL, port)).expect("TCP available");
    let _udp = UdpSocket::bind((LOCAL, port)).expect("UDP available");
}

fn settings(route: Route) -> NetworkSettings {
    let capabilities = match route {
        Route::Tcp => [Listen, OutboundTcp, HttpTracker].into(),
        Route::Private => [Listen, OutboundTcp, HttpsTracker].into(),
        Route::Utp | Route::Outgoing => [Listen, OutboundTcp, HttpTracker, Utp].into(),
    };
    NetworkSettings::new(
        capabilities,
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("listening policy")
}

fn exercise(route: Route) {
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let first = (22000..23000)
        .step_by(10)
        .find(|&start| {
            (start..=start + 2).all(|port| {
                TcpListener::bind((LOCAL, port)).is_ok() && UdpSocket::bind((LOCAL, port)).is_ok()
            })
        })
        .expect("free listening range");
    let port = first + 1;
    let dns = Arc::new(Dns::default());
    let options = options(&db, &root)
        .resolver(dns.clone())
        .listening_port(first)
        .expect("first port belongs to the read-only session");
    let host = ManagedProfile::create(options).expect("profile");
    let app = client(&host);
    let station = (route != Route::Private).then(wire::Http::new);
    let task = match &station {
        Some(site) => select_from(&app, &peer::metainfo(), &site.url()),
        None => wire::private(&app, port),
    };
    ready(&app, task);
    let listening = || app.task_view(task.task).expect("status").status.listening;
    assert_eq!(listening(), Listening::Off);
    assert_eq!(dns.0.load(Ordering::Relaxed), 0);
    if let Some(site) = &station {
        site.quiet();
    }
    vacant(port);

    let occupied = (route == Route::Outgoing).then(|| {
        let holder = TcpListener::bind((LOCAL, port)).expect("foreign listener");
        holder.set_nonblocking(true).expect("inspect queue");
        holder
    });
    let expected = if occupied.is_some() {
        Listening::PortUnavailable
    } else {
        Listening::Active {
            port,
            utp: route == Route::Utp,
            mapping: Mapping::Off,
        }
    };
    host.configure_network(settings(route), Default::default())
        .expect("confirm");
    let request = match &station {
        Some(site) => Some(site.request(if occupied.is_some() { 0 } else { port })),
        None => {
            // The TLS harness has checked the exact port on the current
            // site. Its other listener keeps any attempted fallback queued.
            let mut answer = [0];
            std::io::stdin().read_exact(&mut answer).expect("TLS reply");
            assert_eq!(answer, *b"A");
            assert_eq!(dns.0.load(Ordering::Relaxed), 1);
            None
        }
    };
    poll("managed listener readback", || {
        let actual = listening();
        if matches!(actual, Listening::Active { .. }) {
            assert_eq!(actual, expected);
        }
        (actual == expected).then_some(())
    });
    vacant(first);
    vacant(port + 1);
    if occupied.is_some() {
        assert!(UdpSocket::bind((LOCAL, port)).is_ok());
    } else {
        assert_eq!(
            TcpListener::bind((LOCAL, port))
                .expect_err("listener")
                .kind(),
            ErrorKind::AddrInUse
        );
    }

    wire::transfer(route, port, request);
    let size = if route == Route::Tcp {
        PARTIAL
    } else {
        peer::payload().len()
    };
    let reader = app.open_reader(task.task, file(), WAIT).expect("reader");
    let mut bytes = vec![0; size];
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    reader.cancel();
    assert_eq!(bytes, peer::payload()[..size]);
    // Leave this writer incomplete. Withdrawal must release its listener
    // without relying on completion, retirement or closing the profile.
    if route == Route::Tcp {
        assert_eq!(listening(), expected);
    }
    let closing = host
        .configure_network(NetworkSettings::CLOSED, Default::default())
        .expect("withdraw");
    // Hiding the obsolete review is immediate. The writer's observation
    // of the new policy and kernel release can still be outstanding.
    assert_eq!(listening(), Listening::Off);
    if route == Route::Tcp {
        poll("writer observed withdrawal", || {
            let status = app.task_view(task.task).expect("current").status;
            assert_eq!(status.listening, Listening::Off);
            let observed = status.network?;
            assert_eq!(
                observed.network_version(),
                closing.policy().network_version()
            );
            assert_eq!(observed.settings(), NetworkSettings::CLOSED);
            Some(())
        });
    }
    if let Some(holder) = occupied {
        assert!(matches!(holder.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    }
    poll("kernel released TCP and UDP", || {
        let _tcp = TcpListener::bind((LOCAL, port)).ok()?;
        let _udp = UdpSocket::bind((LOCAL, port)).ok()?;
        Some(())
    });
    vacant(port);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    vacant(port);
}

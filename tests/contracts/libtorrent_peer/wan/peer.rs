//! One isolated IPv4 endpoint and one outbound connection per test grant.
//! The peer speaks the v1 base protocol. No discovery, extensions or retries.

#[path = "peer/layout.rs"]
mod layout;
#[path = "peer/wire.rs"]
mod wire;

use std::{
    io::{self, ErrorKind},
    net::TcpListener,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) use layout::{HASH, metainfo, payload};

#[derive(Default)]
struct State {
    peer_id: OnceLock<[u8; 20]>,
    bytes: AtomicUsize,
    disconnected: AtomicBool,
    retire: AtomicBool,
}

enum Role {
    Supply(usize),
    Receive,
}

pub(super) struct Peer {
    port: u16,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl Peer {
    pub(super) fn seed() -> Self {
        Self::spawn(Role::Supply(layout::COUNT))
    }

    pub(super) fn partial() -> Self {
        Self::spawn(Role::Supply(4))
    }

    pub(super) fn leech() -> Self {
        Self::spawn(Role::Receive)
    }

    fn spawn(role: Role) -> Self {
        let listener = TcpListener::bind(("11.0.0.1", 0)).expect("isolated peer address");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let port = listener.local_addr().expect("bound address").port();
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let thread = thread::spawn(move || {
            let result = serve(listener, role, &shared);
            if !shared.retire.load(Ordering::Acquire) {
                result.expect("peer protocol");
            }
            shared.disconnected.store(true, Ordering::Release);
        });
        Self {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn peer_id(&self) -> Option<[u8; 20]> {
        self.state.peer_id.get().copied()
    }

    pub(super) fn bytes(&self) -> usize {
        self.state.bytes.load(Ordering::Acquire)
    }

    pub(super) fn disconnected(&self) -> bool {
        self.state.disconnected.load(Ordering::Acquire)
    }

    pub(super) fn finish(mut self) {
        self.thread
            .take()
            .expect("not joined")
            .join()
            .expect("peer exited");
        assert!(self.peer_id().is_some() && self.disconnected());
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.state.retire.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(listener: TcpListener, role: Role, state: &State) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !state.retire.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "peer accept timeout");
        match listener.accept() {
            Ok((socket, _)) => {
                drop(listener);
                return wire::run(socket, role, state, deadline);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

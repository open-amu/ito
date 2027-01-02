//! The same isolated endpoint can serve one connection per grant.
//! Only a dedicated, payload-free peer negotiates the PEX extension.

use crate::resume as layout;
#[path = "peer/wire.rs"]
mod wire;

use std::{
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) use layout::{HASH, metainfo, payload, private};

pub(super) use layout::PREFIX_PIECES;
pub(super) const PIECE_BYTES: usize = layout::SIZE;

pub(super) const NEAR: IpAddr = IpAddr::V4(Ipv4Addr::new(11, 0, 0, 1));
pub(super) const LOCAL6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1);
pub(super) const NEAR6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 2);

#[derive(Default)]
struct State {
    peer_id: OnceLock<[u8; 20]>,
    bytes: AtomicUsize,
    repeated: OnceLock<usize>,
    disconnected: AtomicBool,
    retire: AtomicBool,
}

enum Role {
    Supply(usize),
    Topic([u8; 20], SyncSender<()>, Receiver<()>),
    Resume(Option<(SyncSender<usize>, Receiver<()>)>),
    Site(usize),
    Receive,
    Introduce6(u16),
}

pub(super) struct Peer {
    port: u16,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl Peer {
    // The test receives the first requested index and releases that reply
    // once. Dropping its sender also unblocks the peer on assertion failure.
    pub(super) fn held_seed() -> (Self, Receiver<usize>, SyncSender<()>) {
        let (publish, requested) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let seed = Self::spawn(NEAR, Role::Resume(Some((publish, gate))), None);
        (seed, requested, release)
    }

    pub(super) fn resume() -> Self {
        Self::spawn(NEAR, Role::Resume(None), None)
    }

    pub(super) fn finish_resume(self) -> (usize, usize) {
        let peer_state = Arc::clone(&self.state);
        let bytes = self.finish();
        (
            bytes,
            *peer_state.repeated.get().expect("complete resume trace"),
        )
    }

    pub(super) fn seed() -> Self {
        Self::spawn(NEAR, Role::Supply(layout::COUNT), None)
    }

    // One topic and one socket. Confirm an actual request before testing
    // whether the established connection outlives a discovery outage.
    pub(super) fn topic_seed(topic: [u8; 20]) -> (SyncSender<()>, Receiver<()>, Self) {
        let (publish, requested) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let seed = Self::spawn(NEAR, Role::Topic(topic, publish, gate), None);
        (release, requested, seed)
    }

    pub(super) fn site() -> Self {
        Self::spawn(NEAR, Role::Site(layout::COUNT), None)
    }

    pub(super) fn seed6() -> Self {
        Self::spawn(NEAR6.into(), Role::Supply(layout::COUNT), None)
    }

    pub(super) fn introduce6(seed: &Peer) -> Self {
        Self::spawn(NEAR, Role::Introduce6(seed.port()), None)
    }

    // Reserve the socket for observation without racing torrent completion.
    // The test owns one release signal. A dropped sender cancels the wait.
    pub(super) fn gated_seed6() -> (Self, SyncSender<()>) {
        let (release, gate) = mpsc::sync_channel(1);
        let seed = Self::spawn(NEAR6.into(), Role::Supply(layout::COUNT), Some(gate));
        (seed, release)
    }

    pub(super) fn partial() -> Self {
        Self::spawn(NEAR, Role::Supply(PREFIX_PIECES), None)
    }

    // Retain the accept queue across withdrawal. Even a connection that
    // closes before the next assertion must remain observable.
    pub(super) fn reconnectable(private: bool) -> (Self, TcpListener) {
        let listener = TcpListener::bind((NEAR, 0)).expect("isolated peer address");
        let role = if private {
            Role::Site(PREFIX_PIECES)
        } else {
            Role::Supply(PREFIX_PIECES)
        };
        let first = Self::listen(listener.try_clone().expect("same endpoint"), role, None);
        (first, listener)
    }

    pub(super) fn resume_on(listener: TcpListener) -> Self {
        Self::listen(listener, Role::Resume(None), None)
    }

    pub(super) fn leech() -> Self {
        Self::spawn(NEAR, Role::Receive, None)
    }

    fn spawn(address: IpAddr, role: Role, gate: Option<Receiver<()>>) -> Self {
        let listener = TcpListener::bind((address, 0)).expect("isolated peer address");
        Self::listen(listener, role, gate)
    }

    fn listen(listener: TcpListener, role: Role, gate: Option<Receiver<()>>) -> Self {
        listener.set_nonblocking(true).expect("nonblocking accept");
        let port = listener.local_addr().expect("bound address").port();
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let thread = thread::spawn(move || {
            let result = serve(listener, role, gate, &shared);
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

    // Observe the final byte count after the last send and its accounting
    // have both finished. A reader completing cannot fence the peer thread.
    pub(super) fn finish(mut self) -> usize {
        self.thread
            .take()
            .expect("not joined")
            .join()
            .expect("peer exited");
        assert!(self.peer_id().is_some() && self.disconnected());
        self.bytes()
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

fn serve(
    listener: TcpListener,
    role: Role,
    gate: Option<Receiver<()>>,
    state: &State,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !state.retire.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "peer accept timeout");
        match listener.accept() {
            Ok((socket, _)) => {
                drop(listener);
                if let Some(gate) = gate
                    && gate.recv_timeout(Duration::from_secs(15)).is_err()
                {
                    return Ok(());
                }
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

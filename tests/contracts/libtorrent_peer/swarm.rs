//! Independent encrypted seeds initially expose disjoint interior pieces.
//! Only the supervisor may retire a seed or release the remaining bytes.

#[path = "swarm/authority.rs"]
mod authority;
#[path = "swarm/burst.rs"]
mod burst;
#[path = "swarm/connected_peers.rs"]
mod connected_peers;
#[path = "swarm/contention.rs"]
mod contention;
#[path = "swarm/damage.rs"]
mod damage;
#[path = "swarm/rate.rs"]
mod rate;
#[path = "swarm/receiver.rs"]
mod receiver;
#[path = "swarm/sharing.rs"]
mod sharing;
#[path = "swarm/tracker.rs"]
mod tracker;

use super::{
    Libtorrent, LoopbackPeer, Trial, WriteHandle,
    layout::{Format, PIECE},
    poll,
    seed::{Availability, FIRST_AVAILABLE, Seed},
};
use ito_domain::{Download, ManifestId, Session};
use ito_libtorrent::LoopbackSwarm;
use ito_ports::store::History;
use std::ops::Range;
use tracker::Tracker;

const LIMIT: u32 = 256 * 1024;

#[derive(Clone, Copy, Debug)]
pub(super) enum Network {
    Direct,
    Swarm,
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Direct(u16),
    Tracked {
        tracker: u16,
        primary: u16,
        other: Option<u16>,
    },
}

impl Source {
    pub(super) fn initial(self) -> Range<u32> {
        let count = match self {
            Self::Direct(_) => 1,
            Self::Tracked { .. } => 2,
        };
        FIRST_AVAILABLE..FIRST_AVAILABLE + count
    }

    pub(super) fn check_encryption<P>(self, trial: &Trial<P>) {
        if let Self::Tracked { other, .. } = self {
            poll("encrypted seed connections", || {
                let status = trial.driver.swarm(trial.binding).expect("controlled swarm");
                assert_ne!(status.listen_port, 0);
                assert_eq!(
                    (status.download_limit, status.upload_limit),
                    (Some(LIMIT), Some(LIMIT))
                );
                assert_eq!(status.incoming_peers, 0);
                assert!(!status.upload_enabled && !status.upload_fault);
                assert_eq!(status.uploaded_bytes, 0);
                (status.encrypted_peers == 1 + u32::from(other.is_some())).then_some(())
            });
        }
    }

    pub(super) fn bytes(self) -> u64 {
        (self.initial().len() * PIECE) as u64
    }

    pub(super) fn argument(self) -> String {
        match self {
            Self::Direct(port) => port.to_string(),
            Self::Tracked {
                tracker,
                primary,
                other: None,
            } => format!("{tracker}:{primary}"),
            Self::Tracked {
                tracker,
                primary,
                other: Some(other),
            } => format!("{tracker}:{primary}:{other}"),
        }
    }

    pub(super) fn parse(argument: &str) -> Self {
        let ports = argument
            .split(':')
            .map(|s| s.parse().expect("TCP port"))
            .collect::<Vec<u16>>();
        match *ports.as_slice() {
            [port] => Self::Direct(port),
            [tracker, primary] => Self::Tracked {
                tracker,
                primary,
                other: None,
            },
            [tracker, primary, other] => Self::Tracked {
                tracker,
                primary,
                other: Some(other),
            },
            _ => panic!("unexpected source"),
        }
    }

    fn trial(self, magnet: String) -> Trial {
        Trial::attach(|session, history, download, manifest| {
            self.driver(session, history, download, manifest, magnet)
        })
    }

    pub(super) fn driver(
        self,
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        magnet: String,
    ) -> Libtorrent<WriteHandle> {
        match self {
            Self::Direct(port) => Libtorrent::from_magnet(
                session,
                history,
                download,
                manifest,
                magnet,
                LoopbackPeer::new(port).expect("peer"),
                256,
            ),
            Self::Tracked {
                tracker,
                primary,
                other,
            } => {
                let mut allowed = vec![primary];
                allowed.extend(other);
                let network = LoopbackSwarm::announce(
                    tracker,
                    &allowed,
                    tracker::info_hash(&magnet),
                    LIMIT,
                    LIMIT,
                )
                .expect("authorized tracker");
                Libtorrent::from_swarm(session, history, download, manifest, magnet, network, 256)
            }
        }
        .expect("magnet")
    }
}

enum Roster {
    Direct,
    Paired {
        first: Seed,
        port: u16,
        tracker: Tracker,
    },
    Survivor(Tracker),
}

pub(super) fn share_interior(trial: &Trial<()>) {
    receiver::request(trial, receiver::Request::Interior, PIECE as u64);
}

pub(super) fn share_all(trial: &Trial<()>, total: u64) {
    receiver::request(trial, receiver::Request::Complete, total);
}

pub(super) fn reject_damaged_neighbor(trial: &Trial<()>) {
    receiver::request(trial, receiver::Request::CorruptNeighbor, 0);
}

pub(super) fn reject_interior(trial: &Trial<()>) {
    receiver::request(trial, receiver::Request::Blocked, 0);
}

pub(super) struct Peers {
    roster: Roster,
    remaining: Seed,
    primary: u16,
}

impl Peers {
    pub(super) fn full() -> (Self, String) {
        let (remaining, primary, magnet) = Seed::launch(Format::V1, Availability::SecureFull);
        let roster = Roster::Survivor(Tracker::launch(&magnet, &[primary]));
        (
            Self {
                roster,
                remaining,
                primary,
            },
            magnet,
        )
    }

    pub(super) fn uploaded(&mut self) -> u64 {
        self.remaining.uploaded()
    }

    pub(super) fn launch(format: Format, network: Network) -> (Self, String) {
        let (remaining, primary, magnet) = Seed::launch(
            format,
            match network {
                Network::Direct => Availability::Gated,
                Network::Swarm => Availability::SecureB,
            },
        );
        let roster = match network {
            Network::Direct => Roster::Direct,
            Network::Swarm => {
                let (first, port, same) = Seed::launch(format, Availability::SecureA);
                assert_eq!(magnet, same);
                assert_ne!(port, primary);
                let tracker = Tracker::launch(&magnet, &[primary, port]);
                Roster::Paired {
                    first,
                    port,
                    tracker,
                }
            }
        };
        (
            Self {
                roster,
                remaining,
                primary,
            },
            magnet,
        )
    }

    pub(super) fn source(&self) -> Source {
        match &self.roster {
            Roster::Direct => Source::Direct(self.primary),
            Roster::Paired { tracker, port, .. } => Source::Tracked {
                tracker: tracker.port,
                primary: self.primary,
                other: Some(*port),
            },
            Roster::Survivor(tracker) => Source::Tracked {
                tracker: tracker.port,
                primary: self.primary,
                other: None,
            },
        }
    }

    pub(super) fn assert_fenced(&mut self) {
        let Roster::Paired { first, .. } = &mut self.roster else {
            panic!("expected both seeds")
        };
        assert_eq!(first.uploaded(), 0);
        assert_eq!(self.remaining.uploaded(), 0);
    }

    pub(super) fn disconnect_first(mut self, magnet: &str) -> Self {
        if let Roster::Paired {
            mut first, tracker, ..
        } = self.roster
        {
            assert_eq!(first.uploaded(), PIECE as u64);
            assert_eq!(self.remaining.uploaded(), PIECE as u64);
            first.close();
            tracker.close();
            self.roster = Roster::Survivor(Tracker::launch(magnet, &[self.primary]));
        }
        self
    }

    pub(super) fn publish_remaining(&mut self) {
        self.remaining.publish_remaining();
    }

    pub(super) fn close(mut self) {
        match self.roster {
            Roster::Direct => {}
            Roster::Paired { first, tracker, .. } => {
                first.close();
                tracker.close();
            }
            Roster::Survivor(tracker) => {
                assert!(self.remaining.uploaded() >= 30 * PIECE as u64);
                tracker.close();
            }
        }
        self.remaining.close();
    }
}

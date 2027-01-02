//! Only workers retain strong reply senders. An interrupt cannot keep
//! an abandoned call alive or reroute a reply to a new caller.

use super::{OpenResult, ProfileError};
use crate::playback::reader::ReadReply;
use std::sync::{Weak, mpsc::SyncSender};

#[derive(Clone)]
pub(in crate::playback) enum Interrupt {
    Open(Weak<SyncSender<OpenResult>>),
    Read(Weak<ReadReply>),
}

impl Interrupt {
    pub(super) fn pending(&self) -> bool {
        match self {
            Self::Open(reply) => reply.strong_count() != 0,
            Self::Read(reply) => reply.strong_count() != 0,
        }
    }

    pub(in crate::playback) fn send(&self, error: ProfileError) {
        match self {
            Self::Open(reply) => {
                if let Some(reply) = reply.upgrade() {
                    let _ = reply.try_send(Err(error));
                }
            }
            Self::Read(reply) => {
                if let Some(reply) = reply.upgrade() {
                    let _ = reply.try_send(Err(error));
                }
            }
        }
    }
}

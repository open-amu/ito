//! Each fixture injects one independent numeric bootstrap and controllable DHT.

use super::*;
use std::sync::mpsc::{Receiver, SyncSender};

#[derive(Default)]
pub(super) struct Probe {
    pub(super) opened: usize,
    pub(super) closed: usize,
    pub(super) queries: Vec<Topic>,
    pub(super) ports: Vec<(Topic, u16)>,
    pub(super) cancelled: Vec<(Topic, u16)>,
    pub(super) released: Vec<Topic>,
    pub(super) waiting: bool,
    pub(super) fail_open: bool,
    pub(super) fail_poll: bool,
    pub(super) fail_release: bool,
    pub(super) fail_close: bool,
    pub(super) gate: Option<(SyncSender<()>, Receiver<()>)>,
    replies: VecDeque<DiscoveryReply>,
}

impl Probe {
    pub(super) fn reply(&mut self, topic: Topic, port: u16) {
        self.replies.push_back(DiscoveryReply {
            topic,
            peers: vec![peer(port)],
        });
    }
}

struct Fake(Arc<Mutex<Probe>>);

pub(super) fn fixture() -> (Service, Arc<Mutex<Probe>>) {
    let probe = Arc::new(Mutex::new(Probe::default()));
    let log = probe.clone();
    let service = Service::new(move |_, _| {
        let mut state = log.lock().expect("probe");
        if state.fail_open {
            return Err(NativeError::Failed);
        }
        state.opened += 1;
        Ok(Box::new(Fake(log.clone())))
    });
    (service, probe)
}

impl Wire for Fake {
    fn ready(&self) -> NativeResult<bool> {
        Ok(!self.0.lock().expect("probe").waiting)
    }

    fn issue(&mut self, (topic, port): Query) -> NativeResult<()> {
        let mut state = self.0.lock().expect("probe");
        if let Some(port) = port {
            state.ports.push((topic, port.get()));
        } else {
            state.queries.push(topic);
        }
        Ok(())
    }

    fn poll(&mut self) -> NativeResult<Option<DiscoveryReply>> {
        let gate = self.0.lock().expect("probe").gate.take();
        if let Some((started, resume)) = gate {
            started.send(()).expect("entered");
            resume.recv().expect("resume");
        }
        let mut state = self.0.lock().expect("probe");
        if state.fail_poll {
            return Err(NativeError::Failed);
        }
        Ok(state.replies.pop_front())
    }

    fn release(&mut self, (topic, port): Query) -> NativeResult<()> {
        let mut state = self.0.lock().expect("probe");
        if state.fail_release {
            return Err(NativeError::Failed);
        }
        if let Some(port) = port {
            state.cancelled.push((topic, port.get()));
            return Ok(());
        }
        state.released.push(topic);
        state.replies.retain(|page| page.topic != topic);
        Ok(())
    }

    fn close(self: Box<Self>) -> NativeResult<()> {
        let mut state = self.0.lock().expect("probe");
        state.closed += 1;
        state.replies.clear();
        if state.fail_close {
            return Err(NativeError::Failed);
        }
        Ok(())
    }
}

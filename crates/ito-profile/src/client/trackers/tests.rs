//! Proposals may initialize keys, but cannot commit task changes.
//! A blocked provider must never pin an old grant or control version.

mod commands;

use crate::{
    AddOptions, KeySlot, KeyStore, ProfileClient, ProfileError, ProfileId, SecretKey,
    ShutdownState, SourceError, StoreFailure, Task, Torrent,
    fixture::{TORRENT, host_id, profile_with},
};
use ito_credentials::TrackerEdit::{self, Add, Remove, Replace};
use ito_ports::{
    network::TrackerSources,
    sources::{ContentId, MetainfoBytes, SealedSources, SourceStore},
};
use std::{
    collections::HashMap,
    num::NonZeroU16,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

const ORIGINAL: &str = "https://first.invalid/announce?opaque=old";
const OTHER: &str = "https://other.invalid/announce?opaque=new";
const LIMIT: Duration = Duration::from_secs(15);
const FIRST: NonZeroU16 = NonZeroU16::MIN;

#[derive(Default)]
struct Keys {
    stored: Mutex<HashMap<KeySlot, SecretKey>>,
    gate: Mutex<Option<mpsc::Sender<mpsc::Sender<bool>>>>,
    loads: AtomicUsize,
}

impl Keys {
    fn wait(&self, slot: KeySlot) -> Result<(), SourceError> {
        if matches!(slot, KeySlot::Encryption(_))
            && let Some(send) = self.gate.lock().expect("gate").take()
        {
            let (reply, wait) = mpsc::channel();
            send.send(reply).expect("provider");
            if !wait.recv_timeout(LIMIT).expect("answer") {
                return Err(SourceError::KeyUnavailable);
            }
        }
        Ok(())
    }
}

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.loads.fetch_add(1, Ordering::Relaxed);
        self.wait(slot)?;
        self.stored
            .lock()
            .expect("keys")
            .get(&slot)
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(&self, _: ProfileId, slot: KeySlot, key: &SecretKey) -> Result<(), SourceError> {
        self.wait(slot)?;
        let old = self
            .stored
            .lock()
            .expect("keys")
            .insert(slot, SecretKey::new(*key.as_bytes()));
        assert!(old.is_none());
        Ok(())
    }
}

fn create(app: &ProfileClient, private: bool, sourced: bool) -> Task {
    let mut bytes = if sourced {
        format!("d8:announce{}:{ORIGINAL}", ORIGINAL.len()).into_bytes()
    } else {
        vec![b'd']
    };
    bytes.extend_from_slice(&TORRENT[1..TORRENT.len() - 2]);
    if private {
        bytes.extend_from_slice(b"7:privatei1e");
    }
    bytes.extend_from_slice(b"ee");
    let torrent = Torrent::parse(&bytes).expect("torrent");
    let receipt = app
        .add(host_id(), &torrent, AddOptions::default().paused())
        .expect("add");
    app.task(receipt.task).expect("visible")
}

fn propose(
    app: &ProfileClient,
    task: &Task,
    edit: TrackerEdit<'_>,
) -> Result<Option<SealedSources>, ProfileError> {
    // Only wait for entry. A refusal after the provider answers must
    // reach the test without reusing its stale task or authorization.
    let _admission = app
        .shared
        .call(|| Ok(app.shared.scheduler.admit_metainfo()?))?;
    app.prepare_trackers(task, edit, &mut None)
}

fn domains(app: &ProfileClient, proposal: &SealedSources) -> Vec<String> {
    app.shared
        .vault()
        .expect("reader")
        .tracker_sites(TrackerSources::Initial(proposal))
        .expect("authenticated")
        .into_iter()
        .map(|site| site.domain)
        .collect()
}

#[test]
fn adding_the_first_address_provisions_keys_only_after_the_public_input_is_valid() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, false);
    for edit in [
        Remove(FIRST),
        Replace {
            ordinal: FIRST,
            url: OTHER,
        },
        Add("invalid"),
        Add("https://other.invalid/announce?key=new"),
    ] {
        assert_eq!(propose(&app, &task, edit), Err(SourceError::Invalid.into()));
    }
    assert!(keys.stored.lock().expect("keys").is_empty());
    let proposed = propose(&app, &task, Add(OTHER))
        .expect("proposal")
        .expect("first batch");
    assert_eq!(domains(&app, &proposed), ["other.invalid"]);
    assert_eq!(keys.stored.lock().expect("keys").len(), 2);
    assert!(
        app.trackers(task.execution().task)
            .expect("original")
            .is_empty()
    );
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_renewed_grant_stops_the_first_proposal_between_provisioning_and_sealing() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, false);
    let id = task.execution().task;
    let (send, requests) = mpsc::channel();
    *keys.gate.lock().expect("gate") = Some(send);
    let principal = app.scope().principal;
    let worker = std::thread::spawn(move || propose(&app, &task, Add(OTHER)));
    let reply = requests.recv_timeout(LIMIT).expect("initial key");
    let previous = keys.loads.load(Ordering::Relaxed);
    let app = host.client(principal).expect("renewed");
    reply.send(true).expect("late success");
    assert_eq!(
        worker.join().expect("worker"),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(keys.loads.load(Ordering::Relaxed), previous);
    assert!(app.trackers(id).expect("no change").is_empty());
    let task = app.task(id).expect("visible");
    let proposed = propose(&app, &task, Add(OTHER))
        .expect("retry")
        .expect("proposal");
    assert_eq!(domains(&app, &proposed), ["other.invalid"]);
    assert_eq!(keys.stored.lock().expect("keys").len(), 2);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn public_edits_change_only_the_proposed_batch_and_preserve_the_original_receipt() {
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(Arc::new(Keys::default())));
    let task = create(&app, false, true);
    let id = task.execution().task;
    let load = || {
        app.shared
            .store
            .load_sources(app.scope(), id)
            .expect("read")
            .expect("initial")
    };
    let original = load();
    assert_eq!(
        propose(&app, &task, Add("https://other.invalid/announce?key=new")),
        Err(SourceError::Invalid.into())
    );
    let added = propose(&app, &task, Add(OTHER))
        .expect("propose")
        .expect("two");
    assert_eq!(domains(&app, &added), ["first.invalid", "other.invalid"]);
    let changed = propose(
        &app,
        &task,
        Replace {
            ordinal: FIRST,
            url: OTHER,
        },
    )
    .expect("propose")
    .expect("one");
    assert_eq!(domains(&app, &changed), ["other.invalid"]);
    assert_eq!(propose(&app, &task, Add(ORIGINAL)), Ok(Some(load())));
    assert_eq!(propose(&app, &task, Remove(FIRST)), Ok(None));
    assert_eq!(load(), original);
    assert_eq!(app.task(id).expect("same task"), task);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn private_metainfo_refuses_even_a_same_origin_replacement_without_reading_keys() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, true, true);
    let loads = keys.loads.load(Ordering::Relaxed);
    for edit in [
        Add(OTHER),
        Remove(FIRST),
        Replace {
            ordinal: FIRST,
            url: "https://first.invalid/renewed",
        },
    ] {
        let result = propose(&app, &task, edit);
        assert_eq!(result, Err(SourceError::Invalid.into()));
        assert!(!format!("{result:?}").contains("first.invalid"));
    }
    assert_eq!(keys.loads.load(Ordering::Relaxed), loads);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_substituted_content_id_cannot_establish_public_privacy() {
    let changed = MetainfoBytes::new(TORRENT, ContentId::V1([9; 20])).expect("bytes");
    assert_eq!(
        super::super::selection::parse_metainfo(changed).err(),
        Some(StoreFailure::Corrupt.into())
    );
}

#[test]
fn a_lost_or_substituted_replay_key_cannot_propose_even_a_duplicate_edit() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, true);
    let replay = keys
        .stored
        .lock()
        .expect("keys")
        .remove(&KeySlot::Replay)
        .expect("replay");
    assert_eq!(
        propose(&app, &task, Add(ORIGINAL)),
        Err(SourceError::KeyUnavailable.into())
    );
    let mut changed = *replay.as_bytes();
    changed[0] ^= 1;
    keys.insert(
        app.scope().profile,
        KeySlot::Replay,
        &SecretKey::new(changed),
    )
    .expect("substitute");
    assert_eq!(
        propose(&app, &task, Add(ORIGINAL)),
        Err(SourceError::ProtectionFailed.into())
    );
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_blocked_proposal_cannot_outlive_its_grant_version_or_profile() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, mut app) = profile_with(|o| o.keys(keys.clone()));
    let initial = create(&app, false, true);
    let id = initial.execution().task;
    let blocked = |client: &ProfileClient| {
        let task = client.task(id).expect("visible");
        let (send, requests) = mpsc::channel();
        *keys.gate.lock().expect("gate") = Some(send);
        // A resumed writer reserves this same workspace to reload its
        // registration. Force the overlap before waiting for the key.
        let registration = client
            .shared
            .call(|| Ok(client.shared.scheduler.admit_metainfo()?))
            .expect("registration");
        let (refused, retry) = mpsc::channel();
        *client.shared.before_retry.lock().expect("retry gate") = Some(Box::new(move || {
            refused.send(()).expect("waiter");
        }));
        let reader = client.clone();
        let worker = std::thread::spawn(move || propose(&reader, &task, Add(OTHER)));
        retry.recv_timeout(LIMIT).expect("workspace contended");
        drop(registration);
        let reply = requests.recv_timeout(LIMIT).expect("reading");
        (worker, reply)
    };
    for available in [true, false] {
        let (worker, reply) = blocked(&app);
        app = host.client(app.scope().principal).expect("replace grant");
        reply.send(available).expect("late");
        assert_eq!(
            worker.join().expect("joined"),
            Err(StoreFailure::Unauthorized.into())
        );
    }
    let (worker, reply) = blocked(&app);
    app.resume(id, Some(initial.control_version()))
        .expect("change intent");
    reply.send(true).expect("late");
    assert_eq!(
        worker.join().expect("joined"),
        Err(StoreFailure::Busy.into())
    );
    let (worker, reply) = blocked(&app);
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    reply.send(false).expect("late");
    assert_eq!(worker.join().expect("joined"), Err(ProfileError::Closed));
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

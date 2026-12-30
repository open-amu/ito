//! Both candidates use the same stored torrent, tracker and public policy.
//! The observer supplies every byte from a separate process on loopback.

mod manual;
mod playback;

use super::*;
use ito_domain::{
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings,
};
use ito_ports::sources::{SourceError, SourceKind};
use ito_profile::{KeySlot, KeyStore, KeyVersion, ProfileId, SecretKey};
use std::{
    collections::{HashMap, hash_map::Entry},
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Keys(Mutex<HashMap<(ProfileId, KeySlot), SecretKey>>);

impl KeyStore for Keys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.0
            .lock()
            .expect("keys")
            .get(&(profile, slot))
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        let mut keys = self.0.lock().expect("keys");
        let Entry::Vacant(entry) = keys.entry((profile, slot)) else {
            return Err(SourceError::ProtectionFailed);
        };
        entry.insert(SecretKey::new(*key.as_bytes()));
        Ok(())
    }
}

struct Workload {
    root: PathBuf,
    info: Metainfo,
    sources: SourceList,
    keys: Arc<Keys>,
    key_version: KeyVersion,
    settings: NetworkSettings,
}

fn isolated() {
    assert_eq!(std::env::var("ITO_ISOLATED_WAN").as_deref(), Ok("1"));
    let routes = std::fs::read_to_string("/proc/net/route").expect("route table");
    assert_eq!(routes.lines().count(), 1);
    let interfaces = std::fs::read_to_string("/proc/net/dev").expect("interfaces");
    let devices: Vec<_> = interfaces
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').expect("interface").0.trim())
        .collect();
    assert_eq!(devices, ["lo"]);
    assert!(std::net::TcpListener::bind(("11.0.0.1", 0)).is_ok());
}

fn retry(deadline: Instant) {
    assert!(Instant::now() < deadline, "profile timed out");
    std::thread::park_timeout(Duration::from_millis(10));
}

pub(crate) fn run(mode: &str) {
    isolated();
    let port: u16 = input().parse().expect("tracker port");
    assert!(port >= 1024);
    let bytes = std::fs::read("sample.torrent").expect("controlled input");
    let (info, mut sources) = Metainfo::extract(&bytes).expect("fixture");
    assert!(sources.entries().is_empty() && !info.is_private());
    sources
        .push(
            SourceKind::Tracker,
            0,
            &format!("http://11.0.0.1:{port}/announce"),
        )
        .expect("one tracker");
    let download_mib = if mode == "limited" { 8 } else { 512 };
    let workload = Workload {
        root: tempfile::tempdir().expect("managed root").keep(),
        info,
        sources,
        keys: Arc::new(Keys::default()),
        key_version: KeyVersion::new(1).expect("key"),
        settings: NetworkSettings::new(
            [HttpTracker, OutboundTcp].into(),
            NetworkLimits::new(16, download_mib << 20, 8 << 20).expect("profile ceiling"),
        )
        .expect("policy"),
    };
    match mode {
        "manual" => manual::run(workload),
        "limited" => managed(workload, "managed"),
        "managed" | "control" | "linear" | "seek" => managed(workload, mode),
        _ => panic!("unknown candidate"),
    }
}

fn managed(work: Workload, mode: &str) {
    let db = tempfile::tempdir().expect("database");
    let options = ProfileOptions::new(db.path().join("state.db"), work.root)
        .keys(work.keys, work.key_version);
    let profile = ManagedProfile::create(options).expect("create");
    let owner = client(&profile);
    let task_id = select(&owner, &work.info, &work.sources);
    ready(&owner, &[task_id]);
    profile
        .configure_network(work.settings, Default::default())
        .expect("grant");
    if mode == "managed" {
        download(&owner, task_id);
    } else {
        playback::measure(&owner, task_id, mode);
    }
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
}

fn download(owner: &ProfileClient, task_id: TaskId) {
    let deadline = Instant::now() + WAIT;
    while !owner
        .task_view(task_id)
        .expect("completion")
        .record
        .completion()
        .is_some_and(|c| c.all_verified())
    {
        assert!(Instant::now() < deadline, "incomplete transfer");
        std::thread::park_timeout(Duration::from_millis(100));
    }
    sample("verified", Duration::ZERO);
}

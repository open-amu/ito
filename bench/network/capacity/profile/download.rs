//! Both candidates use the same stored torrent, tracker and public policy.
//! The observer supplies every byte from a separate process on loopback.

mod manual;
mod pieces;
mod playback;
mod reopen;

use super::*;
use ito_domain::FileId;
use ito_domain::{
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings,
};
use ito_libtorrent::sources::Metainfo;
use ito_ports::sources::{SourceError, SourceList};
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
    torrent: Torrent,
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
    let grant = if mode == "connections" {
        let peers: u32 = input().parse().expect("peer count");
        assert!(matches!(peers, 16 | 100));
        assert_eq!(NetworkLimits::MAX_SESSION_CONNECTIONS, 200);
        let playback = match input().as_str() {
            "download" => false,
            "playback" => true,
            _ => panic!("unknown connection workload"),
        };
        Some((peers, playback))
    } else {
        None
    };
    let bytes = std::fs::read("sample.torrent").expect("controlled input");
    let (plain, original) = Metainfo::extract(&bytes).expect("fixture");
    assert!(original.entries().is_empty() && !plain.is_private());
    let tracker = format!("http://11.0.0.1:{port}/announce");
    let mut input = format!("d8:announce{}:{tracker}", tracker.len()).into_bytes();
    input.extend_from_slice(bytes.strip_prefix(b"d").expect("dictionary"));
    let (info, sources) = Metainfo::extract(&input).expect("isolated fixture");
    assert_eq!(info.metainfo_bytes(), plain.metainfo_bytes());
    assert_eq!(sources.entries().len(), 1);
    let torrent = Torrent::parse(&input).expect("managed input");
    let limits = match grant {
        Some((limit, _)) => NetworkLimits::new(Some(limit), None, None),
        None => {
            let download_mib = if mode == "limited" { 8 } else { 512 };
            NetworkLimits::new(Some(16), Some(download_mib << 20), Some(8 << 20))
        }
    }
    .expect("profile ceiling");
    let workload = Workload {
        root: tempfile::tempdir().expect("managed root").keep(),
        torrent,
        info,
        sources,
        keys: Arc::new(Keys::default()),
        key_version: KeyVersion::new(1).expect("key"),
        settings: NetworkSettings::new([HttpTracker, OutboundTcp].into(), limits).expect("policy"),
    };
    match mode {
        "manual" | "connections" => manual::run(workload, grant),
        "limited" => managed(workload, "managed"),
        "pieces" => pieces::run(workload),
        "managed" | "files" | "control" | "linear" | "seek" => managed(workload, mode),
        _ => panic!("unknown candidate"),
    }
}

fn managed(work: Workload, mode: &str) {
    let db = tempfile::tempdir().expect("database");
    let options = ProfileOptions::new(db.path().join("state.db"), work.root).keys(work.keys);
    let reopen = (mode == "files").then(|| options.clone());
    let profile = ManagedProfile::create(options).expect("create");
    let owner = client(&profile);
    let task_id = add(&owner, &work.torrent, 1);
    ready(&owner, &[task_id]);
    profile
        .configure_network(work.settings, Default::default())
        .expect("grant");
    if matches!(mode, "managed" | "files") {
        download(&owner, task_id);
    } else {
        playback::measure(&owner, task_id, mode);
    }
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    if let Some(options) = reopen {
        let options = options.expected(profile.profile_id());
        drop(owner);
        drop(profile);
        let (profile, owner, opened, elapsed) = reopen::checked(options, task_id);
        let files = owner.files(task_id).expect("original members");
        assert_eq!(files.len(), 2000);
        assert!(files.iter().all(|file| file.selected && !file.missing));
        assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
        sample("opened", opened);
        sample("rechecked", elapsed);
    }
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

//! Offline commands and observations need no driver calls from the host.

use ito_profile::{
    Activity, AddOptions, ErrorAction, FileChoice, Filter, HostTaskId, ListUpdate, ManagedProfile,
    NetworkCapability, NetworkConditions, NetworkLimits, NetworkSettings, PrincipalId,
    ProfileError, ProfileOptions, QueueMove, ReadStatus, Session, SharingGoal, SharingPolicy,
    ShutdownState, TaskEdit, TaskLimits, Torrent, UploadState, WaitReason,
    create_private_directory, info,
};
use std::{
    error::Error,
    fs::File,
    io::{self, Write},
    path::Path,
    time::Duration,
};

// One file containing the byte 'a'. No tracker, web seed or external input.
const TORRENT: &[u8] = b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

fn main() -> Result<(), Box<dyn Error>> {
    let build = info();
    assert!(build.network.contains(NetworkCapability::HttpTracker));
    println!(
        "Ito {} with {:?}, up to {} downloads per process",
        build.engine_version,
        build.backends,
        Session::MAX_DOWNLOADS
    );
    assert!(build.network.contains(NetworkCapability::Listen));
    assert!(build.network.contains(NetworkCapability::Utp));
    assert!(build.network.contains(NetworkCapability::PortMapping));
    let workspace = tempfile::tempdir()?;
    let database = workspace.path().join("database");
    let downloads = workspace.path().join("downloads");
    create_private_directory(&database)?;
    // This input needs no keys. For sourced torrents on macOS, pass an
    // unlocked Keychain via options.keys. Keep old slots after rotate_key.
    // Omit listening_port to derive a stable block from the profile ID.
    // Choosing the first port alone grants no permission to listen.
    let options = ProfileOptions::new(database.join("tasks.db"), workspace.path().join("default"))
        .additional_roots(std::slice::from_ref(&downloads))?
        .listening_port(25000)?
        .wait_budget(Duration::from_secs(10));
    let profile = ManagedProfile::create(options)?;
    let operation = add_download(
        &profile,
        &database,
        downloads,
        &workspace.path().join("copies"),
    );

    // Drain even after a failed command. A timeout leaves this profile in charge.
    let shutdown = profile.shutdown(Duration::from_secs(20));
    if shutdown == Ok(ShutdownState::Clean) && operation.is_ok() {
        drop(profile);
        workspace.close()?;
        return Ok(());
    }
    let _ = workspace.keep();
    match shutdown? {
        ShutdownState::Clean => operation,
        ShutdownState::Pending | ShutdownState::TimedOut => Err(ProfileError::Timeout.into()),
    }
}

fn add_download(
    profile: &ManagedProfile,
    database: &Path,
    downloads: std::path::PathBuf,
    copies: &Path,
) -> Result<(), Box<dyn Error>> {
    // Set shared limits at each open. Keep this example offline.
    assert_eq!(
        profile.network_policy()?.policy().settings(),
        NetworkSettings::CLOSED
    );
    use NetworkCapability::{Dht, HttpTracker, Ipv6, OutboundTcp, Pex};
    // Public torrents use the default DHT contacts. PEX needs an existing connection.
    // IPv6 DHT and outbound TCP work without a listener. Add Listen to advertise
    // only on a matching global address, and Utp to accept that transport too.
    // With Listen, opt into PortMapping for NAT-PMP. Listening::Active
    // reports the local port and a separate Mapping result.
    let features = [OutboundTcp, Ipv6, HttpTracker, Dht, Pex];
    // Desktop defaults. Mobile budgets still need device measurements.
    // No rate limits. An explicit cap can be
    // independent, for example NetworkLimits::new(None, None, Some(1 << 20)).
    let budget = NetworkSettings::new(features.into(), NetworkLimits::default())
        .ok_or("empty capabilities")?;
    let policy = profile.configure_network(
        budget,
        NetworkConditions {
            paused: true,
            ..Default::default()
        },
    )?;
    let confirmed = policy.policy().settings();
    let limits = confirmed.limits().ok_or("missing limits")?;
    assert_eq!(
        limits.requested_connections(),
        NetworkLimits::DEFAULT_CONNECTIONS
    );
    if let Some(available) = limits.handle_limit() {
        assert_eq!(limits.connections(), available);
        assert!(available < limits.requested_connections());
    }
    assert_eq!(profile.network_policy()?.policy().settings(), confirmed);
    assert_eq!(policy.policy().budget_shares().get(), 1);
    let principal = PrincipalId::new(1).ok_or("invalid principal")?;
    // The limit can precede the first grant. A paused task still holds files.
    profile.set_task_limit(principal, Some(1))?;
    let client = profile.client(principal)?;
    let list = client.subscribe(Filter::All)?;
    let wait = Duration::from_secs(1);
    assert_eq!(list.next(wait)?, Some(ListUpdate::Full(Vec::new())));

    // The host supplies the original bytes for v1, v2 and hybrid torrents.
    // Ito selects the wire topic and retains the complete content identity.
    let torrent = Torrent::parse(TORRENT)?;
    // Padding and links have no selectable FileId. Choose the first
    // payload for the reader, but submit the entire selection at once.
    let file = torrent.files().first().ok_or("no selectable payload")?;
    // Persist a fresh UUID and the original input and options per addition.
    let key: HostTaskId = "54de75d0-3a58-4ca5-bbaf-189ebcc324f4".parse()?;
    save(&database.join("download"), key, TORRENT)?;
    let upload = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    let receipt = client.add(
        key,
        &torrent,
        AddOptions::new(FileChoice::All)
            .output(downloads.clone())
            .sharing(upload.clone()),
    )?;

    // Each next confirms the previous update. Apply rows in delivery order.
    let mut tasks = std::collections::BTreeMap::new();
    let update = list.next(wait)?.ok_or(ProfileError::Timeout)?;
    let rows = match update {
        ListUpdate::Full(rows) => {
            tasks.clear();
            rows
        }
        ListUpdate::Changed(rows) => rows,
    };
    for row in rows {
        tasks.insert(row.record.task.get(), row);
    }
    let current = tasks
        .get(&receipt.task.get())
        .ok_or("creation absent from the list")?;
    assert_eq!(current.record.control_version, receipt.control_version);
    assert_eq!(current.title.as_deref(), Some("a"));
    assert_eq!(current.status.sharing.policy(), upload);
    assert_ne!(current.status.sharing.state, UploadState::Active);
    let files = client.files(receipt.task)?;
    assert_eq!(files[0].path, "a");
    assert!(files[0].selected && !files[0].missing);
    // Larger selections can contain reservations with saved_path=None
    // and missing=false until the first write creates a physical file.
    let saved = files[0].saved_path.as_ref().ok_or("missing output")?;
    assert!(saved.is_absolute() && saved.ends_with("downloads/a"));
    // An external player needs a completed file. The path proves no progress.
    println!(
        "selected task {}: {:?}",
        receipt.task.get(),
        current.status.activity
    );
    list.cancel();
    let cancelled = list.next(wait).expect_err("cancelled subscription");
    assert_eq!(cancelled.action(), ErrorAction::Stop);

    // Apply settings before opening a reader. A new control version ends the old read grant.
    let disabled = TaskEdit::Sharing(SharingPolicy::Disabled);
    let version = client.configure_task(
        receipt.task,
        disabled.clone(),
        Some(receipt.control_version),
    )?;
    assert_ne!(version, receipt.control_version);
    assert_eq!(
        client.configure_task(receipt.task, disabled, Some(version))?,
        version
    );
    let sharing = client.task_view(receipt.task)?.status.sharing;
    assert_eq!(sharing.state, UploadState::Disabled);
    if let Some(totals) = sharing.totals {
        println!(
            "payload down {} up {} ratio {:?}",
            totals.downloaded_bytes(),
            totals.uploaded_bytes(),
            totals.ratio()
        );
    }

    // One queued task is already at the front. Explicit versions
    // protect the sequence even when an edit leaves the order unchanged.
    let front = client.configure_task(
        receipt.task,
        TaskEdit::Queue(QueueMove::Front),
        Some(version),
    )?;
    assert_eq!(front, version);
    let limits = TaskLimits::new(Some(2), Some(1 << 20), None).ok_or("invalid ceiling")?;
    let capped = client.configure_task(receipt.task, TaskEdit::Limits(limits), Some(front))?;
    client.configure_task(
        receipt.task,
        TaskEdit::Prefer(vec![file.file_id]),
        Some(capped),
    )?;
    // Request sensitive details only while displaying them. This input is offline.
    assert!(client.trackers(receipt.task)?.is_empty());
    assert!(client.connected_peers(receipt.task)?.is_empty());

    // Opening a file requests priority without pausing another download.
    if client.task_view(receipt.task)?.status.activity == Activity::Waiting(WaitReason::Capacity) {
        println!("Waiting for a download session");
    }
    // Use the same reader for a finished episode while its siblings are
    // still queued or paused. Ito checks the shared edge pieces too.
    // This new task lacks its only byte, so a timeout must leave it alone.
    let reader = client.open_reader(receipt.task, file.file_id, Duration::from_secs(10))?;
    let mut byte = [7];
    if reader.read_at(0, &mut byte, Duration::from_millis(20))? != ReadStatus::TimedOut
        || byte != [7]
    {
        return Err("unexpected offline playback".into());
    }
    reader.cancel();

    // A request for an unfinished file must not create a destination.
    create_private_directory(copies)?;
    let destination = copies.join("saved");
    let copy = client.export(receipt.task, file.file_id, &destination)?;
    assert_eq!(copy.run(), Err(ProfileError::ReaderClosed));
    assert!(!destination.try_exists()?);

    // Recheck only if the user accepts replacement of missing files.
    let accepted = client.recheck(receipt.task)?;
    let check = client.task_view(receipt.task)?;
    assert_eq!(check.record.control_version, accepted);
    if check.record.recheck_requested {
        println!("The requested check is still pending");
    }
    assert!(client.exit_review(receipt.task)?.is_none());

    // Use verified bytes for progress. Payload can include duplicate blocks.
    let task = client.task_view(receipt.task)?;
    if let Some(review) = task.status.network {
        for feature in features {
            println!("{feature:?} restriction {:?}", review.denial(feature));
        }
    }
    // Online, one usable source can keep discovery active if another fails.
    assert_eq!(task.status.discovery, ito_profile::Discovery::Off);
    assert_eq!(task.status.listening, ito_profile::Listening::Off);
    println!(
        "activity {:?}, discovery {:?}, verified {:?}, last completion {:?}",
        task.status.activity,
        task.status.discovery,
        task.status.verified,
        task.record.completion()
    );

    // Show the owner every allocation. Without explicit consent to delete
    // these originals, ordinary removal keeps them.
    let review = client.deletion_review(receipt.task)?;
    // Always show the registered directory together with the relative names.
    assert!(review.output() == downloads);
    for (id, path) in review.files() {
        println!("Allocated file {} at {path}", id.get());
    }
    client.remove(review.task(), Some(review.control_version()))?;
    Ok(())
}

fn save(path: &Path, key: HostTaskId, input: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(&key.to_bytes())?;
    file.write_all(input)?;
    file.sync_all()
}

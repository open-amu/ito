//! A host can queue a choice and observe its own commands without scheduling
//! any driver calls. This example uses only private temporary files.

use ito_profile::{
    Activity, Filter, LayoutEntry, ManagedProfile, Metainfo, NetworkCapability, NetworkConditions,
    NetworkLimits, NetworkSettings, PrincipalId, ProfileError, ProfileOptions, ProfileRequest,
    ReadStatus, ShutdownState, WaitReason, create_private_directory,
};
use std::{
    error::Error,
    fs::File,
    io::{self, Write},
    num::NonZeroU16,
    path::Path,
    time::Duration,
};

// One file containing the byte 'a'. No tracker, web seed or external input.
const TORRENT: &[u8] = b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

fn main() -> Result<(), Box<dyn Error>> {
    let workspace = tempfile::tempdir()?;
    let database = workspace.path().join("database");
    let downloads = workspace.path().join("downloads");
    create_private_directory(&database)?;
    create_private_directory(&downloads)?;
    let options = ProfileOptions::new(database.join("tasks.db"), downloads)
        .wait_budget(Duration::from_secs(10));
    let profile = ManagedProfile::create(options)?;
    let operation = add_download(&profile, &database);

    // One shutdown drains every active writer, even after an uncertain
    // command. A timeout leaves ownership with this same profile.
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

fn add_download(profile: &ManagedProfile, database: &Path) -> Result<(), Box<dyn Error>> {
    // Supply the totals once per open. Ito divides them when writers join
    // and leave. Keep the example offline even if the input later changes.
    let budget = NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::new(12, 8 << 20, 1 << 20).ok_or("invalid limits")?,
    )
    .ok_or("empty capabilities")?;
    let policy = profile.configure_network(
        budget,
        NetworkConditions {
            paused: true,
            ..Default::default()
        },
    )?;
    assert_eq!(policy.policy().settings(), budget);
    assert_eq!(policy.policy().budget_shares().get(), 1);
    let principal = PrincipalId::new(1).ok_or("invalid principal")?;
    let client = profile.client(principal)?;
    let mut view = client.snapshot(Filter::All)?;
    let changes = client.subscribe(view.cursor(), NonZeroU16::MAX)?;

    let (info, sources) = Metainfo::extract(TORRENT).map_err(ProfileError::from)?;
    let create = client.request()?;
    save(&database.join("create"), create, TORRENT)?;
    let receipt = client.create(create, &info, &sources)?;
    let entries = client.layout(receipt.task)?.entries();
    let [LayoutEntry::Payload { file_id, .. }] = entries.as_slice() else {
        return Err("expected one selectable file".into());
    };
    let select = client.request()?;
    let choice = format!(
        "{} {} {}",
        receipt.task.get(),
        receipt.control_version.get(),
        file_id.get()
    );
    save(&database.join("select"), select, choice.as_bytes())?;
    let chosen = client.select(select, receipt.task, receipt.control_version, &[*file_id])?;
    if client.receipt(select)? != Some(chosen) {
        return Err("missing selection receipt".into());
    }

    // A receipt sets our goal. Only a batch from the log can advance
    // the saved cursor, even when the batch has no visible rows.
    while view.cursor().scanned() < chosen.sequence.get() {
        let batch = changes
            .next_batch(Duration::from_secs(1))?
            .ok_or(ProfileError::Timeout)?;
        let statuses = batch.statuses;
        if let Some(durable) = batch.durable {
            view.apply(&durable)?;
            changes.acknowledge(view.cursor())?;
        }
        // A live update can be ahead of this replica during catch-up.
        for update in statuses {
            if view.rows().iter().any(|row| {
                row.task == update.task
                    && row.control_version == update.control_version
                    && !row.released
            }) {
                println!(
                    "task {} verified {:?}, traffic {:?}",
                    update.task.get(),
                    update.status.verified,
                    update.status.traffic
                );
            }
        }
    }
    if view
        .rows()
        .first()
        .is_none_or(|row| row.task != receipt.task)
    {
        return Err("creation absent from the view".into());
    }
    changes.cancel();

    // A queued download still has run intent. Opening a selected file
    // requests priority without pausing or resuming any other task.
    if client.task_view(chosen.task)?.status.activity == Activity::Waiting(WaitReason::Capacity) {
        println!("Waiting for a download session");
    }
    // The same calls read a completed selection offline, even while paused.
    // Here the selection is new and no peer can supply this missing byte.
    // A timeout must leave the caller's destination unchanged.
    let reader = client.open_reader(chosen.task, *file_id, Duration::from_secs(10))?;
    let mut byte = [7];
    if reader.read_at(0, &mut byte, Duration::from_millis(20))? != ReadStatus::TimedOut
        || byte != [7]
    {
        return Err("unexpected offline playback".into());
    }
    reader.cancel();

    // Use one observation for the last sealed result and the current
    // activity. A fresh selection may still be waiting for its first seal.
    // Cumulative payload includes duplicate blocks. Use verified bytes
    // for progress even when the payload count exceeds the file size.
    let task = client.task_view(chosen.task)?;
    println!(
        "activity {:?}, discovery {:?}, verified {:?}, last completion {:?}",
        task.status.activity,
        task.status.discovery,
        task.status.verified,
        task.record.completion()
    );
    Ok(())
}

// This single-user example has two fixed operations. A real host saves the
// same key, user and exact input together in its own durable command log.
fn save(path: &Path, key: ProfileRequest, input: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(&key.to_bytes())?;
    file.write_all(input)?;
    file.sync_all()
}

//! A parse result alone does not prove the host can acquire the choice.

use super::*;
use ito_contracts::ManagedDir;
use ito_domain::{ManifestId, Selection};
use ito_ports::files::routing::{Destination, Routes};
use ito_profile::{
    AddOptions, FileChoice, HostTaskId, ManagedProfile, PrincipalId, ProfileOptions, ShutdownState,
};

#[test]
fn a_full_file_list_and_its_shared_piece_have_separate_admission_checks() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let profile =
        ManagedProfile::create(ProfileOptions::new(db.path().join("tasks.db"), root.path()))
            .expect("create");
    let app = profile
        .client(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    for count in [257, 2_000, 8_192, 8_193, 100_000, 256] {
        let raw = layouts::members(count, "");
        assert_eq!(
            inspect(&raw).trim_end(),
            format!("1 0 16384 {} {count}", count.div_ceil(16384))
        );
        let torrent = Torrent::parse(&raw).expect("parsed");
        assert_eq!(torrent.files().len(), count);
        let key = HostTaskId::from_bytes((count as u128).to_be_bytes());
        let all = AddOptions::new(FileChoice::All).paused();
        let receipt = app
            .add(key, &torrent, all.clone())
            .unwrap_or_else(|failure| panic!("add {count}: {failure:?}"));
        let files = app.files(receipt.task).expect("selection");
        assert_eq!(files.len(), count);
        assert!(files.iter().all(|file| file.selected && !file.missing));
        let created = files
            .iter()
            .filter(|file| file.saved_path.is_some())
            .count();
        assert_eq!(created, if count == 256 { 256 } else { 16 });
        assert_eq!(app.add(key, &torrent, all), Ok(receipt));
    }
    let raw = layouts::members(8192, "");
    let torrent = Torrent::parse(&raw).expect("boundary");
    let last = torrent.files().last().expect("file").file_id;
    let choice = AddOptions::new(FileChoice::Only(vec![last])).paused();
    let receipt = app
        .add(HostTaskId::from_bytes([2; 16]), &torrent, choice)
        .expect("one file");
    let files = app.files(receipt.task).expect("listing");
    assert_eq!(files.len(), 8192);
    assert!(
        files
            .iter()
            .all(|file| file.selected == (file.file_id == last))
    );
    let (info, _) = Metainfo::extract(&raw).expect("layout");
    let manifest_id = ManifestId::new(1).expect("manifest");
    let manifest = info.layout(manifest_id).expect("slots");
    let selected = Selection::new(&manifest, manifest_id, &[last]).expect("selected");
    let routes = Routes::new(&manifest, &selected).expect("map");
    let piece = routes.piece(0).expect("piece");
    let slices = piece.slices().collect::<Vec<_>>();
    assert_eq!(slices.len(), 2);
    assert!(slices[0].destination == Destination::Boundary);
    assert_eq!(slices[0].absolute, 0..8191);
    assert!(slices[1].destination == Destination::Payload(last));
    assert_eq!(slices[1].absolute, 8191..8192);
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_preferred_tail_can_be_reselected_reopened_and_removed_without_creating_it() {
    use ito_profile::TaskEdit;
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let owner = PrincipalId::new(1).expect("principal");
    let app = profile.client(owner).expect("grant");
    let key = HostTaskId::from_bytes([6; 16]);
    let input = Torrent::parse(&layouts::members(2000, "")).expect("layout");
    let all = AddOptions::new(FileChoice::All).paused();
    let receipt = app.add(key, &input, all.clone()).expect("reserve");
    let task = receipt.task;
    let last = input.files()[1999].file_id;
    let preference = TaskEdit::Prefer(vec![last]);
    let version = app
        .configure_task(task, preference.clone(), Some(receipt.control_version))
        .expect("prefer");
    assert_eq!(
        app.configure_task(task, preference, Some(version)),
        Ok(version)
    );
    let changed = app.select(task, Some(version), &[last]).expect("tail");
    let paused = app.pause(task, Some(changed)).expect("stay paused");
    assert_eq!(paused, changed);
    let id = profile.profile_id();
    let wait = Duration::from_secs(10);
    assert_eq!(profile.shutdown(wait), Ok(ShutdownState::Clean));
    drop((app, profile));
    let profile = ManagedProfile::open(options.expected(id)).expect("reopen");
    let app = profile.client(owner).expect("renew");
    let files = app.files(task).expect("exact selection");
    assert_eq!(files.len(), 2000);
    assert!(
        files
            .iter()
            .all(|f| f.selected == (f.file_id == last) && !f.missing)
    );
    assert!(files[1999].saved_path.is_none());
    assert_eq!(app.add(key, &input, all), Ok(receipt));
    let ids = input.files().iter().map(|f| f.file_id).collect::<Vec<_>>();
    let restored = app.select(task, Some(changed), &ids).expect("select all");
    let files = app.files(task).expect("all reserved");
    assert!(files.iter().all(|f| f.selected && !f.missing));
    assert_eq!(files.iter().filter(|f| f.saved_path.is_some()).count(), 16);
    let removed = app.remove(task, Some(restored)).expect("remove");
    assert_eq!(app.remove(task, Some(removed)), Ok(removed));
    assert_eq!(profile.shutdown(wait), Ok(ShutdownState::Clean));
}

//! A parse result alone does not prove the host can acquire the choice.

use super::*;
use ito_contracts::ManagedDir;
use ito_domain::{ManifestId, Selection};
use ito_ports::{
    files::routing::{Destination, Routes},
    store::StoreFailure,
};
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
    let mut refusals = Vec::new();
    for count in [257, 2000, 8192, 256] {
        let raw = layouts::members(count, "");
        assert_eq!(inspect(&raw).trim_end(), format!("1 0 16384 1 {count}"));
        let torrent = Torrent::parse(&raw).expect("parsed");
        assert_eq!(torrent.files().len(), count);
        let key = HostTaskId::from_bytes((count as u128).to_be_bytes());
        let all = AddOptions::new(FileChoice::All).paused();
        let receipt = match app.add(key, &torrent, all.clone()) {
            Ok(receipt) => receipt,
            Err(error) => {
                assert!(!root.path().join("x").exists());
                refusals.push((count, error));
                continue;
            }
        };
        let files = app.files(receipt.task).expect("selection");
        assert_eq!(files.len(), count);
        assert!(files.iter().all(|file| file.selected && !file.missing));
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
    // The managed choice is still bounded at 256 payloads even when
    // both parsers and the shared boundary file support this layout.
    assert_eq!(
        refusals,
        [257, 2_000, 8_192].map(|count| (count, ProfileError::Storage(StoreFailure::OutOfRange)))
    );
}

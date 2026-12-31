//! A released task retains just the title. Displaying it confers no right to the files.

use crate::{
    AddOptions, FileChoice, HostTaskId, PrincipalId, ProfileError, ShutdownState, Torrent,
    fixture::{TORRENT, eventually, profile},
};
use std::time::Duration;

#[cfg(unix)]
#[test]
fn a_root_move_hides_only_the_unusable_absolute_path_without_losing_the_file() {
    use crate::{ManagedProfile, ProfileOptions};
    use std::fs;
    let (_sessions, temp, host, app) = profile();
    let task = app
        .add(
            HostTaskId::from_bytes([8; 16]),
            &Torrent::parse(TORRENT).expect("parse"),
            AddOptions::default().paused(),
        )
        .expect("add")
        .task;
    let output = temp.path().join("output");
    let longer = output.join("x/long-filename-after-moving-the-root.mkv");
    assert_eq!(
        host.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    fs::rename(output.join("x/b"), &longer).expect("rename");
    fs::write(&longer, b"a").expect("original");
    let mut deep = temp.path().canonicalize().expect("system prefix");
    let limit = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let mut extra = limit - deep.as_os_str().len() - 18;
    while extra > 220 {
        deep.push("d".repeat(199));
        fs::create_dir(&deep).expect("parent");
        extra -= 200;
    }
    deep.push("r".repeat(extra - 1));
    let reopen = |root| {
        let host = ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
            .expect("reopen");
        let app = host
            .client(PrincipalId::new(1).expect("owner"))
            .expect("client");
        let files = app.files(task).expect("list originals");
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|file| file.selected && !file.missing));
        assert_eq!(
            host.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        files
    };
    fs::rename(&output, &deep).expect("move");
    let files = reopen(deep.clone());
    assert_eq!(files[0].saved_path, Some(deep.join("x/a")));
    assert!(files[1].saved_path.is_none(), "overlong path");
    fs::rename(&deep, &output).expect("return");
    let files = reopen(output);
    assert_eq!(files[1].saved_path.as_ref(), Some(&longer));
    assert_eq!(fs::read(longer).expect("unchanged"), b"a");
}

#[test]
fn the_title_outlives_the_file_names_but_only_for_the_owner() {
    let (_sessions, _temp, host, app) = profile();
    let torrent = Torrent::parse(TORRENT).expect("parse before admission");
    assert_eq!(torrent.title(), "x");
    let files = torrent.files();
    assert_eq!(files.len(), 2);
    assert_eq!((files[0].path.as_str(), files[0].bytes), ("a", 0));
    assert_eq!((files[1].path.as_str(), files[1].bytes), ("b", 1));
    let key = HostTaskId::from_bytes([5; 16]);
    let options = AddOptions::new(FileChoice::Only(vec![files[0].file_id])).paused();
    let row = app.add(key, &torrent, options.clone()).expect("create");
    let visible = app.files(row.task).expect("authorized");
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[1].file_id, files[1].file_id);
    assert!(!visible[1].selected);
    assert_eq!(visible[1].verified_bytes, None);
    let other = host
        .client(PrincipalId::new(2).expect("second"))
        .expect("authorize");
    assert_eq!(other.files(row.task).err(), Some(ProfileError::Missing));
    assert_eq!(other.task_view(row.task).err(), Some(ProfileError::Missing));
    app.remove(row.task, Some(row.control_version))
        .expect("accepted");
    eventually(|| app.task_view(row.task).expect("tombstone").record.released);
    assert_eq!(
        app.task_view(row.task).expect("released").title.as_deref(),
        Some("x")
    );
    assert_eq!(app.files(row.task).expect("released names").len(), 0);
    assert_eq!(app.add(key, &torrent, options.clone()), Ok(row));
    assert!(app.files(row.task).expect("no resurrection").is_empty());
    assert_eq!(
        host.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(app.files(row.task).err(), Some(ProfileError::Closed));
}

#[test]
fn every_slot_can_be_listed_without_choosing_or_opening_a_file() {
    use ito_ports::files::MAX_SLOTS;
    use std::{fmt::Write, time::Instant};
    let (_sessions, _temp, host, app) = profile();
    let mut raw = String::from("d4:infod5:filesl");
    let parent = "d".repeat(231);
    let title = "題".repeat(85);
    for index in 0..MAX_SLOTS {
        write!(raw, "d6:lengthi1e4:pathl231:{parent}8:{index:04}.mkvee").expect("path");
    }
    write!(
        raw,
        "e4:name255:{title}12:piece lengthi16384e6:pieces20:01234567890123456789ee"
    )
    .expect("title");
    let start = Instant::now();
    let torrent = Torrent::parse(raw.as_bytes()).expect("layout");
    assert_eq!(torrent.title(), title);
    let parsed = start.elapsed();
    // All concurrent choices borrow the single application-owned index.
    // There is no second mapping to rebuild while waiting for admission.
    use ito_ports::sources::{MetainfoLayout, SourceError};
    let other = ito_domain::ManifestId::new(2).expect("different mapping");
    assert_eq!(
        torrent.info.for_manifest(other).err(),
        Some(SourceError::Invalid)
    );
    let start = Instant::now();
    let task = crate::fixture::unselected(&app, raw.as_bytes()).task;
    let admission = start.elapsed();
    let start = Instant::now();
    let files = app.files(task).expect("all payloads");
    let read = start.elapsed();
    assert_eq!(files.len(), MAX_SLOTS);
    for (index, file) in files.iter().enumerate() {
        assert_eq!(file.file_id.get(), index as u64 + 1);
        assert_eq!(file.path, format!("{parent}/{index:04}.mkv"));
        assert_eq!(file.bytes, 1);
        assert!(!file.selected && file.verified_bytes.is_none());
    }
    let row = app.task_view(task).expect("authorized");
    assert_eq!(row.title.as_deref(), Some(title.as_str()));
    assert_eq!(row.record.selection, None);
    assert_eq!(row.record.creation, crate::CreationStage::Ready);
    assert_eq!(
        host.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    eprintln!(
        "slots={} title={} envelope={} paths={} parse={parsed:?} admission={admission:?} list={read:?}",
        files.len(),
        title.len(),
        raw.len(),
        files.iter().map(|f| f.path.len()).sum::<usize>()
    );
}

#[test]
fn a_full_selection_lists_every_renamed_member_and_refuses_one_more_before_allocation() {
    use ito_ports::{files::MAX_TARGETS, store::StoreFailure};
    use std::{fmt::Write, fs, time::Instant};
    let (_sessions, temp, host, app) = profile();
    let mut raw = String::from("d4:infod5:filesl");
    for index in 0..=MAX_TARGETS {
        write!(raw, "d6:lengthi1e4:pathl8:{index:04}.mkvee").expect("name");
    }
    raw.push_str("e4:name4:Show12:piece lengthi16384e6:pieces20:01234567890123456789ee");
    let torrent = Torrent::parse(raw.as_bytes()).expect("all slots");
    let folder = temp.path().join("output/Show");
    let ids: Vec<_> = torrent.files().iter().map(|file| file.file_id).collect();
    let key = HostTaskId::from_bytes([3; 16]);
    let next = crate::fixture::next_window(&app);
    for choice in [FileChoice::All, FileChoice::Only(ids.clone())] {
        assert_eq!(
            app.add(key, &torrent, AddOptions::new(choice)),
            Err(ProfileError::Storage(StoreFailure::OutOfRange))
        );
        assert_eq!(crate::fixture::receipt(&app, next), None);
        assert!(!folder.exists());
    }
    let options = AddOptions::new(FileChoice::Only(ids[..MAX_TARGETS].to_vec())).paused();
    let begin = Instant::now();
    let accepted = app.add(key, &torrent, options.clone()).expect("maximum");
    let task = accepted.task;
    assert_eq!(
        crate::fixture::receipt(&app, next)
            .expect("no earlier window")
            .task,
        task
    );
    let prepare = begin.elapsed();
    assert_eq!(
        app.select(task, Some(accepted.control_version), &ids),
        Err(ProfileError::Storage(StoreFailure::OutOfRange))
    );
    for index in 0..MAX_TARGETS {
        fs::rename(
            folder.join(format!("{index:04}.mkv")),
            folder.join(format!("new-{index:04}.mkv")),
        )
        .expect("rename");
    }
    let begin = Instant::now();
    let files = app.files(task).expect("find original objects");
    let listing = begin.elapsed();
    assert_eq!(files.len(), MAX_TARGETS + 1);
    for (index, item) in files[..MAX_TARGETS].iter().enumerate() {
        assert_eq!(item.path, format!("{index:04}.mkv"));
        assert_eq!(
            item.saved_path,
            Some(folder.join(format!("new-{index:04}.mkv")))
        );
        assert!(item.selected && !item.missing && item.verified_bytes.is_none());
    }
    let extra = &files[MAX_TARGETS];
    assert!(extra.saved_path.is_none() && !extra.missing && !extra.selected);
    let begin = Instant::now();
    assert_eq!(app.add(key, &torrent, options), Ok(accepted));
    let replay = begin.elapsed();
    assert_eq!(
        fs::read_dir(&folder).expect("unchanged").count(),
        MAX_TARGETS
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    eprintln!("selected={MAX_TARGETS} prepare={prepare:?} listing={listing:?} replay={replay:?}");
}

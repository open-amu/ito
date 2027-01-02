//! Native slots, display paths, reservations and the initial grant must
//! survive as a single ordered set, including the last short page.

use super::*;

mod edits;
mod interruptions;

struct Album(u64);

impl Album {
    fn names(&self) -> MetainfoBytes {
        let files = (1..=self.0)
            .map(|slot| FileName {
                file_id: file(slot),
                path: format!("part-{slot}"),
                bytes: 1,
            })
            .collect();
        envelope(ORIGINAL).with_names(std::sync::Arc::new(
            TorrentNames::new("Album".into(), true, files).expect("file names"),
        ))
    }

    fn all(&self) -> InitialSelection {
        let ids = (1..=self.0).map(file).collect::<Vec<_>>();
        InitialSelection {
            host_task_id: HostTaskId::from_bytes([7; 16]),
            start: Start::Paused,
            sharing: Default::default(),
            all_files: true,
            input: SelectionInput::before_dispatch(
                self,
                ManifestId::new(18).expect("manifest"),
                &ids,
            )
            .expect("all files"),
            metainfo: self.names(),
        }
    }

    fn insert(&self, db: &Connection, request: Request, plan: CommitPlan) -> Result<Receipt> {
        let initial = self.all();
        let name = crate::sources::metainfo::Record::new(initial.metainfo.clone());
        let plan = plan.with_initial(initial).expect("all files");
        let files = (1..=self.0)
            .map(|slot| {
                let mut item = payload(slot, &format!("Album/part-{slot}"));
                item.saved.as_mut().expect("reserved").inode = None;
                item
            })
            .collect::<Vec<_>>();
        let group = ManagedFiles {
            manifest: &manifest(),
            metainfo: Some(&name),
            sources: None,
            payloads: Some(&files),
        };
        accept_with_files(db, &FixedClock, request, &plan, Some(group))
    }
}

impl MetainfoLayout for Album {
    fn for_manifest(
        &self,
        id: ManifestId,
    ) -> std::result::Result<(MetainfoBytes, FileManifest), SourceError> {
        let slots = (1..=self.0)
            .map(|slot| LayoutEntry::Payload {
                file_id: file(slot),
                bytes: 1,
            })
            .collect::<Vec<_>>();
        Ok((
            self.names(),
            FileManifest::new(id, 16_384, &slots).expect("native slots"),
        ))
    }
}

#[test]
fn all_members_survive_the_last_short_page_and_reopen() -> Result<()> {
    for count in [257, 2000, 8193, 100_000] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let scope = request.scope;
        let started = std::time::Instant::now();
        let receipt = store
            .writer
            .transact(move |db| Album(count).insert(db, request, plan))?;
        let elapsed = started.elapsed();
        store.close()?;
        let opened = std::time::Instant::now();
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        eprintln!(
            "sqlite {count} members, admission {elapsed:?}, reopen {:?}",
            opened.elapsed()
        );
        let current = store
            .file_listing(scope, receipt.task)
            .expect("read")
            .expect("active");
        let (_, saved) = current.locations.expect("reserved");
        assert_eq!(current.files.len(), count as usize);
        assert_eq!(saved.len(), current.files.len());
        for (index, (name, item)) in current.files.iter().zip(saved).enumerate() {
            assert_eq!(name.file_id.get(), index as u64 + 1);
            assert_eq!(item.file_id, name.file_id);
            let location = item.saved.expect("reserved");
            assert!(location.inode.is_none());
            assert_eq!(location.path, format!("Album/{}", name.path));
        }
        drop(current.files);
        let (accepted, _) = store
            .added(scope, root(), &[target()], &Album(count).all(), false)
            .expect("replay")
            .expect("original");
        assert_eq!(accepted, receipt);
        store.close()?;
    }
    Ok(())
}

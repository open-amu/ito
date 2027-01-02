//! No failure while sealing or saving a source may publish a partial
//! attachment or leave a usable task, file claim, event or receipt.

use super::*;
use ito_ports::acceptance::Command;
use ito_ports::sources::{MAX_CIPHERTEXT_BYTES, MAX_SOURCE_BYTES, MAX_SOURCES};

fn none_committed(db: &Database, host: &Host, client: Client) {
    assert_eq!(source_counts(db), (0, 0));
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(counts(db), (0, 0, 0));
    let request = client.create(1, 2, 3);
    assert_eq!(
        host.service.receipt(client.scope, request.command.id()),
        Ok(None)
    );
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn losing_the_key_before_or_during_sealing_never_falls_back_to_bare_creation() {
    for lock in [Step::Tag, Step::Seal(2)] {
        let (db, host, client, dir, root) = setup();
        let before = fs::read_dir(dir.path()).expect("registered root").count();
        let unavailable = Vault::with_gate(move |step| {
            if step == lock {
                return Err(SourceError::KeyUnavailable);
            }
            Ok(())
        });
        assert_eq!(
            host.files(&root).sources(&unavailable).create(
                client.create(1, 2, 3),
                &targets(),
                &sources()
            ),
            Err(SourceAdmissionError::Sources(SourceError::KeyUnavailable))
        );
        none_committed(&db, &host, client);
        assert_eq!(
            fs::read_dir(dir.path()).expect("no container").count(),
            before
        );
        let vault = Vault::default();
        let receipt = create(&host, client, &root, &vault);
        vault.verify(&load(&host, client, receipt.task), &sources());
    }
}

#[test]
fn a_skipped_source_or_an_aborted_write_rolls_back_the_entire_file_acceptance() {
    for error in ["RAISE(IGNORE)", "RAISE(ABORT,'interrupted')"] {
        let (db, host, client, _dir, root) = setup();
        let connection = Connection::open(db.path()).expect("inject failure");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER interrupt_source BEFORE INSERT ON network_sources
             WHEN NEW.ordinal=2 BEGIN SELECT {error}; END;"
            ))
            .expect("install fault");
        let vault = Vault::default();
        assert!(
            host.files(&root)
                .sources(&vault)
                .create(client.create(1, 2, 3), &targets(), &sources())
                .is_err()
        );
        none_committed(&db, &host, client);
        connection
            .execute_batch("DROP TRIGGER interrupt_source")
            .expect("restore");
        let receipt = create(&host, client, &root, &vault);
        assert_eq!(db.totals(), Totals::created(1));
        assert_eq!(counts(&db), (1, 2, 2));
        assert_eq!(source_counts(&db), (1, 3));
        vault.verify(&load(&host, client, receipt.task), &sources());
    }
}

#[test]
fn empty_lists_and_malformed_envelopes_never_allocate_output_files() {
    let (db, host, client, dir, root) = setup();
    let before = fs::read_dir(dir.path()).expect("registered root").count();
    let files = host.files(&root);
    let request = client.create(1, 2, 3);
    let unused = Vault::with_gate(|_| panic!("empty list must not use the vault"));
    assert_eq!(
        files
            .sources(&unused)
            .create(request.clone(), &targets(), &SourceList::new()),
        Err(SourceAdmissionError::Sources(SourceError::Invalid))
    );
    for (length, error) in [
        (0, SourceError::ProtectionFailed),
        (MAX_CIPHERTEXT_BYTES + 1, SourceError::Limit),
    ] {
        let vault = Vault::returning_bytes(length);
        assert_eq!(
            files
                .sources(&vault)
                .create(request.clone(), &targets(), &sources()),
            Err(SourceAdmissionError::Sources(error))
        );
        assert_eq!(vault.issued(), 1);
        none_committed(&db, &host, client);
    }
    assert_eq!(
        fs::read_dir(dir.path()).expect("no container").count(),
        before
    );
}

#[test]
fn the_largest_admissible_group_fits_the_budget_and_round_trips_in_order() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::returning_bytes(MAX_CIPHERTEXT_BYTES);
    let mut list = SourceList::new();
    for i in 0..MAX_SOURCES {
        let mut value = format!("https://mirror-{i}.example/announce?passkey=");
        value.push_str(&"x".repeat(MAX_SOURCE_BYTES - value.len()));
        list.push(SourceKind::Tracker, u16::try_from(i).expect("tier"), &value)
            .expect("maximum valid list");
    }
    assert_eq!(
        list.push(SourceKind::Tracker, 0, PRIMARY),
        Err(SourceError::Limit)
    );
    let submit = || {
        host.files(&root)
            .sources(&vault)
            .create(client.create(1, 2, 3), &targets(), &list)
    };
    let receipt = submit().expect("admit maximum");
    assert_eq!(submit(), Ok(receipt));
    assert_eq!(vault.issued(), MAX_SOURCES);
    assert_eq!(source_counts(&db), (1, MAX_SOURCES));
    vault.verify(&load(&host, client, receipt.task), &list);
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn managed_dispatch_keeps_the_original_download_and_every_distinct_source_role() {
    let (db, host, client, _dir, root) = setup();
    let request = client.create(1, 2, 3);
    let Command::Create(command) = request.command else {
        panic!("create fixture")
    };
    let mut list = trackers(PRIMARY, PRIMARY, 1);
    for kind in [SourceKind::WebSeed, SourceKind::HttpSeed] {
        list.push(kind, 0, PRIMARY)
            .expect("same URL in another role");
    }
    list.push(SourceKind::ExplicitPeer, 0, "192.0.2.1:6881")
        .expect("explicit peer");
    let vault = Vault::default();
    let files = host.files(&root);
    let receipt = files
        .sources(&vault)
        .create(request.clone(), &targets(), &list)
        .expect("accept");
    let sealed = load(&host, client, receipt.task);
    assert_eq!(source_counts(&db), (1, 4));
    assert_eq!(vault.issued(), 4);
    assert_eq!(sealed.entries()[0].tier(), 0);
    vault.verify(&sealed, &list);
    let initial = host.snapshot(client.scope, receipt.task);
    assert_eq!(initial.download(), command.download);
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(receipt.task, &root)
        .expect("writer");
    assert_eq!(attempt.execution, initial.execution());
    let bound = host.snapshot(client.scope, receipt.task);
    assert_eq!(bound.download(), command.download);
    assert_eq!(load(&host, client, receipt.task), sealed);
    remove(&host, client, receipt);
    assert_eq!(files.release(receipt.task), Ok(false));
    assert_eq!(load(&host, client, receipt.task), sealed);
    driver.stop();
    drained(&host, client, attempt);
    assert_eq!(files.release(receipt.task), Ok(true));
    assert_eq!(
        host.store.load_sources(client.scope, receipt.task),
        Ok(None)
    );
    assert_eq!(
        files.sources(&vault).create(request, &targets(), &list),
        Ok(receipt)
    );
}

#[test]
fn a_vault_cannot_substitute_the_owner_tag_or_ordered_roles_before_container_creation() {
    use ito_ports::sources::{SourceContext, SourceVault};
    enum Fault {
        Owner,
        Tag,
        Order,
        Missing,
    }
    impl SourceVault for Fault {
        fn tag(&self, _: SourceBinding, _: &SourceList) -> Result<[u8; 32], SourceError> {
            Ok([1; 32])
        }
        fn seal(&self, _: SourceContext, _: &str) -> Result<Vec<u8>, SourceError> {
            panic!("the batched provider owns the key")
        }
        fn seal_sources(
            &self,
            mut owner: SourceBinding,
            _: &SourceList,
            mut tag: [u8; 32],
        ) -> Result<SealedSources, SourceError> {
            let mut list = sources();
            match self {
                Self::Owner => owner.source = SourceId::new(77).expect("another source"),
                Self::Tag => tag[0] ^= 1,
                Self::Order => {
                    list = trackers(PRIMARY, FALLBACK, 0);
                    list.push(SourceKind::WebSeed, 0, "https://seed.invalid/")
                        .expect("seed");
                }
                Self::Missing => list = trackers(PRIMARY, FALLBACK, 1),
            }
            list.seal_with(owner, tag, |_, _| Ok(vec![1]))
        }
    }
    let (db, host, client, dir, root) = setup();
    let directories = || fs::read_dir(dir.path()).expect("root").count();
    let before = directories();
    for fault in [Fault::Owner, Fault::Tag, Fault::Order, Fault::Missing] {
        assert_eq!(
            host.files(&root).sources(&fault).create(
                client.create(1, 2, 3),
                &targets(),
                &sources()
            ),
            Err(SourceAdmissionError::Sources(SourceError::ProtectionFailed))
        );
        none_committed(&db, &host, client);
        assert_eq!(directories(), before);
    }
}

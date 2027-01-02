//! Replay one original request across remote writer handoff and rotation.
//! Its commitment survives release even when both sets of envelopes are gone.

use super::{
    rotation::{self, CURRENT, INITIAL, Only},
    *,
};
use ito_credentials::Vault;
use ito_ports::{
    sources::{
        MetadataInput, MetadataStore, SourceError, SourceKind, SourceList, SourceStore, SourceVault,
    },
    store::StoreFailure,
};
use ito_runtime::{ServiceError, SourceAdmissionError};

fn list(endpoint: &str) -> SourceList {
    let mut initial = SourceList::new();
    initial
        .push(SourceKind::Tracker, 0, endpoint)
        .expect("test source");
    initial
}

pub(super) fn apply(host: &Host, client: Client, root: &Root, chain: &Keychain, role: &str) {
    let scope = client.scope;
    let profile = scope.profile;
    let active = match role {
        "create" | "before" | "inserted" => INITIAL,
        "supplement" | "verify" | "release" | "replay" => CURRENT,
        _ => panic!("unknown keychain role"),
    };
    let vault = Vault::new(chain, profile, active);
    if role == "create" {
        vault.provision().expect("private profile");
    } else if role == "supplement" {
        rotation::replacement(chain, profile);
    }
    let files = host.files(root);
    let protected = files.sources(&vault);
    let request = client.create(1, 2, 3);
    let original = list("https://initial.invalid/fixture-1");
    let (info, batch) = metainfo();
    let receipt = protected
        .create_with_metainfo(
            request.clone(),
            &targets(),
            &original,
            info.metainfo_bytes(),
        )
        .expect("admit or replay");
    assert_eq!(
        host.service.receipt(scope, request.command.id()),
        Ok(Some(receipt))
    );
    assert_eq!(
        protected.create_with_metainfo(
            request.clone(),
            &targets(),
            &list("https://changed.invalid/fixture-2"),
            info.metainfo_bytes()
        ),
        Err(SourceAdmissionError::Service(ServiceError::Storage(
            StoreFailure::RequestConflict
        )))
    );
    let task = host.snapshot(scope, receipt.task);
    let initial = || {
        host.store
            .load_sources(scope, receipt.task)
            .expect("initial batch")
    };
    let late = || {
        host.store
            .load_metadata_sources(scope, receipt.task)
            .expect("metadata batch")
    };
    if role == "replay" {
        assert!(task.is_released());
        assert!(initial().is_none() && late().is_none());
        assert_eq!(files.release(receipt.task), Ok(false));
        return;
    }
    let saved = initial().expect("live source");
    vault.verify(&saved).expect("old reference");
    assert!(vault.tag(saved.binding(), &original).expect("replay tag") == *saved.tag());
    match role {
        "create" => return,
        "before" | "inserted" => rotation::interrupt(chain, profile, role == "before"),
        "release" => {
            vault
                .verify_metadata(&late().expect("retained"))
                .expect("retained batch");
            assert_eq!(files.release(receipt.task), Ok(true));
            assert!(initial().is_none() && late().is_none());
            assert_eq!(
                protected.create_with_metainfo(
                    request,
                    &targets(),
                    &original,
                    info.metainfo_bytes()
                ),
                Ok(receipt)
            );
            return;
        }
        "supplement" | "verify" => {}
        _ => panic!("unexpected live batch"),
    }

    let binding = task.writers().bindings().next().expect("native writer");
    let input =
        MetadataInput::new(binding, saved.binding().source, layout()).expect("known layout");
    let prior = late();
    assert_eq!(prior.is_none(), role == "supplement");
    protected
        .supplement(scope, input, &batch)
        .expect("admit or replay metadata");
    let metadata = late().expect("committed supplement");
    if let Some(previous) = prior {
        assert!(metadata == previous);
    }
    assert_eq!(metadata.sources().binding(), saved.binding());
    assert!(metadata.sources().tag() != saved.tag());
    assert!(initial().as_ref() == Some(&saved));
    assert_eq!(host.snapshot(scope, receipt.task), task);

    let first = Only::new(chain, INITIAL);
    let latest = Only::new(chain, CURRENT);
    let old_keys = Vault::new(&first, profile, CURRENT);
    let new_keys = Vault::new(&latest, profile, CURRENT);
    assert_eq!(old_keys.verify(&saved), Ok(()));
    assert_eq!(new_keys.verify(&saved), Err(SourceError::KeyUnavailable));
    assert_eq!(
        old_keys.verify_metadata(&metadata),
        Err(SourceError::KeyUnavailable)
    );
    assert_eq!(new_keys.verify_metadata(&metadata), Ok(()));
}

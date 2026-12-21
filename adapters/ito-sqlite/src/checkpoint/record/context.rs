//! Bind a checkpoint to the complete immutable inputs. A changed root,
//! physical routing or slot order invalidates all earlier candidate bits.

use crate::selection::encode_layout;
use ito_domain::{Binding, Download, Selection};
use ito_ports::{
    files::{Artifact, FileKind, Manifest, Payload},
    store::History,
};
use sha2::{Digest, Sha256};

pub(super) fn fingerprint(
    history: History,
    download: Download,
    binding: Binding,
    choice: &Selection,
    base: &Manifest,
    payloads: &[Payload],
) -> [u8; 32] {
    let execution = binding.attempt.execution;
    let mut hash = Sha256::new();
    hash.update(b"ito/checkpoint/context/1");
    for field in [
        history.profile.get(),
        history.epoch.get(),
        download.source.get(),
        download.output.get(),
        execution.task.get(),
        execution.id.get(),
        execution.generation.get(),
        execution.session.instance.get(),
        execution.session.epoch.get(),
        binding.attempt.number.get(),
        binding.id.get(),
        choice.manifest_id().get(),
        choice.selection_version().get(),
    ] {
        hash.update(field.to_be_bytes());
    }
    bytes(&mut hash, &encode_layout(choice.manifest()));
    hash.update((choice.files().len() as u64).to_be_bytes());
    for file in choice.files() {
        hash.update(file.get().to_be_bytes());
    }
    hash.update(base.root.get().to_be_bytes());
    hash.update(base.container.get().to_be_bytes());
    hash.update((base.artifacts.len() as u64).to_be_bytes());
    for member in &base.artifacts {
        artifact(&mut hash, member);
    }
    hash.update((payloads.len() as u64).to_be_bytes());
    for payload in payloads {
        hash.update(payload.file_id.get().to_be_bytes());
        artifact(&mut hash, &payload.artifact);
    }
    hash.finalize().into()
}

fn bytes(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value);
}

fn artifact(hash: &mut Sha256, member: &Artifact) {
    hash.update(member.identity.get().to_be_bytes());
    hash.update([match member.target.kind {
        FileKind::Payload => 1,
        FileKind::Boundary => 2,
        FileKind::Temporary => 3,
        FileKind::Control => 4,
        FileKind::Hidden => 5,
    }]);
    bytes(hash, member.target.path.as_bytes());
    bytes(hash, member.key.as_bytes());
}

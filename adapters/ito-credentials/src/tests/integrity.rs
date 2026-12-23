//! The envelope checks every field, including the provisional key reference.
//! A valid slot by itself cannot prove the canonical replay commitment.

use super::*;

#[test]
fn a_slot_only_opens_for_its_original_owner_role_position_count_and_tag() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = attach(&vault, &input());
    let context = saved.context(1).expect("slot");
    let bytes = saved.entries()[0].ciphertext();
    let key = keys
        .load(OWNER.profile, KeySlot::Encryption(VERSION))
        .expect("key");
    for other in [
        SourceContext {
            binding: SourceBinding {
                profile: ProfileId::new(4).expect("profile"),
                ..OWNER
            },
            ..context
        },
        SourceContext {
            binding: SourceBinding {
                task: TaskId::new(4).expect("task"),
                ..OWNER
            },
            ..context
        },
        SourceContext {
            binding: SourceBinding {
                source: SourceId::new(4).expect("source"),
                ..OWNER
            },
            ..context
        },
        SourceContext {
            kind: SourceKind::HttpSeed,
            ..context
        },
        SourceContext { tier: 0, ..context },
        SourceContext {
            ordinal: 2,
            ..context
        },
        SourceContext {
            count: 2,
            ..context
        },
        SourceContext {
            tag: [4; 32],
            ..context
        },
    ] {
        assert!(matches!(
            envelope::open(other, bytes, VERSION, &key),
            Err(SourceError::ProtectionFailed)
        ));
    }
    assert!(
        envelope::open(context, bytes, VERSION, &key)
            .expect("original")
            .as_slice()
            == TRACKER.as_bytes()
    );
}

#[test]
fn malformed_shapes_fail_before_key_lookup_and_changed_bytes_never_verify() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = attach(&vault, &input());
    let original = saved.entries()[0].ciphertext();
    let verify = |bytes| {
        let entry = SealedEntry::new(SourceKind::Tracker, 1, bytes).expect("bounded");
        let set = SealedSources::new(OWNER, *saved.tag(), vec![entry]).expect("set");
        assert_eq!(vault.verify(&set), Err(REJECT));
    };
    keys.lookups.take();
    for bytes in [vec![1], vec![0; 128], vec![1; MAX_SOURCE_BYTES + 50]] {
        verify(bytes);
    }
    let mut zero = original.to_vec();
    zero[1..=8].fill(0);
    verify(zero);
    assert_eq!(keys.lookups.take(), 0);
    for end in 1..original.len() {
        verify(original[..end].to_vec());
    }
    for i in 0..original.len() {
        let mut changed = original.to_vec();
        changed[i] ^= 2;
        verify(changed);
    }
}

#[test]
fn an_authentic_envelope_with_a_different_list_commitment_is_rejected() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut different = SourceList::new();
    different
        .push(SourceKind::Tracker, 1, "https://other.invalid/")
        .expect("input");
    let stale = vault.tag(OWNER, &different).expect("other tag");
    let saved = vault
        .seal_sources(OWNER, &input(), stale)
        .expect("valid slot");
    assert_eq!(vault.verify(&saved), Err(REJECT));
}

#[test]
fn an_attachment_never_loads_a_second_encryption_key_for_a_mixed_version() {
    let keys = Keys::default();
    let first = Vault::new(&keys, OWNER.profile, VERSION);
    let next = Vault::new(&keys, OWNER.profile, NEXT);
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, TRACKER).expect("second");
    let tag = first.tag(OWNER, &list).expect("tag");
    let mixed = list
        .seal_with(OWNER, tag, |ctx, url| {
            if ctx.ordinal == 1 {
                first.seal(ctx, url)
            } else {
                next.seal(ctx, url)
            }
        })
        .expect("individually authenticated");
    keys.lookups.take();
    assert_eq!(first.verify(&mixed), Err(REJECT));
    assert_eq!(keys.lookups.take(), 2);
}

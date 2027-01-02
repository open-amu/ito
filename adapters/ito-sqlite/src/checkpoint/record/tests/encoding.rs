//! The on-disk format is stable independently of a successful round trip.

use super::*;

#[test]
fn bitmap_requires_canonical_tail_bits_and_exact_length_within_the_piece_limit() {
    for count in [1, 7, 8, 9, MAX_PIECES - 1, MAX_PIECES] {
        let flags = (0..count).map(|n| n % 3 == 0).collect::<Vec<_>>();
        let mut bytes = bitmap::encode(&flags);
        assert_eq!(bitmap::decode(count, &bytes).expect("all flags"), flags);
        bytes.push(0);
        assert!(matches!(
            bitmap::decode(count, &bytes),
            Err(StoreError::Corrupt)
        ));
    }
    for (count, bytes) in [
        (0, vec![]),
        (1, vec![2]),
        (8, vec![]),
        (9, vec![1, 128]),
        (MAX_PIECES + 1, vec![0; MAX_PIECES / 8 + 1]),
    ] {
        assert!(matches!(
            bitmap::decode(count, &bytes),
            Err(StoreError::Corrupt)
        ));
    }
}

#[test]
fn counter_encoding_preserves_unsigned_maxima_and_rejects_unknown_gap_flags() {
    let sample = SharingSample {
        binding: binding(),
        monotonic_ms: 0,
        downloaded_bytes: 0,
        uploaded_bytes: u64::MAX,
    };
    let stats = SharingStats::new(sample.clone())
        .observe(
            SharingSample {
                monotonic_ms: u64::MAX,
                downloaded_bytes: u64::MAX,
                uploaded_bytes: 0,
                ..sample
            },
            SharingInterval::ActiveSince(0),
        )
        .expect("full unsigned range");
    let mut bytes = counters::encode(&stats);
    assert_eq!(counters::decode(binding(), &bytes).expect("rebuild"), stats);
    assert!(matches!(
        counters::decode(binding(), &bytes[..48]),
        Err(StoreError::Corrupt)
    ));
    for invalid in (8..15).chain(16..=u8::MAX) {
        bytes[48] = invalid;
        assert!(matches!(
            counters::decode(binding(), &bytes),
            Err(StoreError::Corrupt)
        ));
    }
    let restored = stats.after_restore();
    let bytes = counters::encode(&restored);
    assert_eq!(bytes[48], 15);
    assert_eq!(
        counters::decode(binding(), &bytes).expect("new origin"),
        restored
    );
}

#[test]
fn the_first_format_binds_the_exact_layout_group_and_counters_in_big_endian_order() {
    let f = Fixture::new();
    f.save(1).expect("save");
    let (context, digest): (String, String) =
        f.db.query_row(
            "SELECT hex(context),hex(digest) FROM checkpoints",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("digests");
    // Independently encoded with fixed-width fields and length-prefixed bytes.
    assert_eq!(
        context,
        "E8BA48319B28BBFB4A52388E21DB8FE769F94F52360F6B3E7DD34841332A955E"
    );
    assert_eq!(
        digest,
        "3B5E29B94B9F790061F773160E67E8FF20798189A361AE92B7EA096F393A5BB0"
    );
}

#[test]
fn visible_paths_are_not_part_of_the_stable_checkpoint_identity() -> Result<()> {
    let mut f = Fixture::new();
    f.payloads[0].saved = Some(ito_ports::files::SavedFile {
        parent: token(18),
        identity: token(17),
        path: "folder/a".into(),
        inode: core::num::NonZeroU128::new(u128::MAX),
    });
    f.save(1)?;
    let expected = f.load()?;
    f.payloads[0].saved.as_mut().expect("saved").path = "folder/b".into();
    assert_eq!(f.load()?, expected);
    f.payloads[0].saved = None;
    assert_eq!(f.load()?, expected);
    f.payloads[0] = Payload::new(f.choice.files()[0], token(19));
    assert!(matches!(f.load(), Err(StoreError::StalePlan)));
    Ok(())
}

#[test]
fn the_active_meter_roundtrips_unsigned_values_and_cannot_be_cleared_to_fake_an_old_slot() {
    let f = Fixture::new();
    let initial = SharingSample {
        binding: binding(),
        monotonic_ms: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    let progressed = SharingSample {
        binding: binding(),
        monotonic_ms: u64::MAX,
        downloaded_bytes: 1,
        uploaded_bytes: u64::MAX,
    };
    let stats = SharingStats::new(initial)
        .observe_meter(progressed, u64::MAX)
        .expect("all ticks");
    let saved = Checkpoint::new(
        CheckpointSerial::new(1).expect("first"),
        binding(),
        f.choice.clone(),
        Capture {
            format: f.format.clone(),
            verified: vec![true, false],
            downloaded_bytes: 1,
            uploaded_bytes: u64::MAX,
            active_ms: u64::MAX,
            needs_recheck: false,
        },
        ito_ports::checkpoint::MeterBaseline::Open(stats),
    )
    .expect("coherent");
    save(&f.db, f.history, f.download, &saved, &f.base, &f.payloads).expect("save");
    assert_eq!(f.load().expect("round trip"), saved);
    f.db.execute("UPDATE checkpoints SET active_counter=NULL", [])
        .expect("lost meter");
    assert!(matches!(f.load(), Err(StoreError::Corrupt)));
}

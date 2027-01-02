//! A change in either parser must be visible, even when both reject the input.

#[path = "import_limits/layouts.rs"]
mod layouts;
#[path = "import_limits/selection.rs"]
mod selection;
#[path = "import_limits/sources.rs"]
mod sources;

use ito_libtorrent::sources::Metainfo;
use ito_ports::sources::SourceError::{self, Invalid, Limit};
use ito_profile::{ProfileError, Torrent};
use std::{
    io::{Seek, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn inspect(bytes: &[u8]) -> String {
    let mut input = tempfile::tempfile().expect("input");
    input.write_all(bytes).expect("original bytes");
    input.rewind().expect("rewind");
    let mut child = Command::new(std::env::var_os("ITO_LT_ADDRESS").expect("native probe"))
        .arg("--inspect")
        .stdin(input)
        .stdout(Stdio::piped())
        .spawn()
        .expect("start metadata inspection");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "inspection failed with {status}");
                break;
            }
            Ok(None) if Instant::now() < deadline => std::thread::yield_now(),
            _ => {
                ito_contracts::crash::reap(&mut child);
                panic!("missing inspection result");
            }
        }
    }
    std::io::read_to_string(child.stdout.take().expect("result")).expect("inspection")
}

const INFO: &str = "d6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789e";
const SINGLE: &str = "1 0 16384 1 1";

#[derive(Default)]
struct Comparison(Vec<(String, SourceError)>);

impl Comparison {
    // The oracle reports v1, v2, piece length, piece count, and total slots.
    // Check the visible payload count independently of native padding slots.
    fn accepted(
        &mut self,
        case: &str,
        bytes: &[u8],
        expected: &str,
        payloads: usize,
    ) -> Option<Torrent> {
        assert_eq!(inspect(bytes).trim_end(), expected, "{case}");
        match Torrent::parse(bytes) {
            Ok(torrent) => {
                assert_eq!(torrent.files().len(), payloads, "{case}");
                Some(torrent)
            }
            Err(ProfileError::Source(error)) => {
                self.0.push((case.into(), error));
                None
            }
            Err(error) => panic!("{case}: {error:?}"),
        }
    }
}

fn refused(case: &str, bytes: &[u8], native: &str, error: SourceError) {
    assert_eq!(inspect(bytes).trim_end(), native, "{case}");
    assert_eq!(
        Torrent::parse(bytes).err(),
        Some(ProfileError::Source(error)),
        "{case}"
    );
}

#[test]
fn the_same_input_can_only_differ_at_documented_import_limits() {
    // Generate and release each large input before starting the next one.
    let mut comparison = Comparison::default();
    layouts::compare(&mut comparison);
    sources::compare(&mut comparison);
    let large = INFO.replace("16384", "8388608");
    for (case, bytes, expected, count) in [
        (
            "large private unsorted",
            format!("d4:info{}e", large.replacen('d', "d7:privatei2e", 1)).into_bytes(),
            "1 0 8388608 1 1",
            1,
        ),
        (
            "large many files",
            String::from_utf8(layouts::members(8193, ""))
                .expect("generated")
                .replace("16384", "8388608")
                .into_bytes(),
            "1 0 8388608 1 8193",
            8193,
        ),
        (
            "wrong tier and leading zero",
            format!(
                "d13:announce-listli1ee4:info{}e",
                INFO.replace("i1e", "i01e")
            )
            .into_bytes(),
            SINGLE,
            1,
        ),
    ] {
        comparison.accepted(case, &bytes, expected, count);
    }
    let differences = comparison
        .0
        .iter()
        .map(|(name, error)| (name.as_str(), *error))
        .collect::<Vec<_>>();
    assert_eq!(differences.as_slice(), DIFFERENCES);
}

// Only these libtorrent successes are refused by Torrent::parse. Store
// every exact case and classification so a disappearing difference or
// a fixture silently dropped from the matrix also forces a review.
const DIFFERENCES: &[(&str, SourceError)] = &[
    // The manifest counts padding slots and rejects zero padding and links.
    ("files-8193", Invalid),
    ("files-100000", Invalid),
    ("zero pad", Invalid),
    ("link", Invalid),
    ("8193 with pad", Invalid),
    // The host scanner still stops at three million tokens.
    ("tokens-3000001", Limit),
    ("tokens-10000000", Limit),
    // The host scanner still requires canonical v1 dictionaries.
    ("unsorted", Invalid),
    ("leading zero", Invalid),
    // Intentional. Two parsers can disagree on which duplicate is authoritative.
    ("duplicate", Invalid),
    // The native envelope refuses discovery keys and noncanonical privacy.
    ("inner tracker", Invalid),
    ("inner tiers", Invalid),
    ("private-i2e", Invalid),
    ("private-i-1e", Invalid),
    ("private-1:0", Invalid),
    ("private-i00e", Invalid),
    // Source intake rejects excess addresses and malformed tiers.
    ("trackers-129", Limit),
    ("tiers-129", Limit),
    ("seeds-129", Limit),
    ("address-4097", Limit),
    ("wrong list", Invalid),
    ("wrong tier", Invalid),
    // These combinations must still fail for their independent restrictions.
    // The private integer precedes the length and is not a canonical flag.
    ("large private unsorted", Invalid),
    // The file count, independent of the accepted 8 MiB piece.
    ("large many files", Invalid),
    // Both a malformed tracker tier and a noncanonical integer.
    ("wrong tier and leading zero", Invalid),
];

//! Receipts outlive sessions, selections and event retention. Use explicit
//! encodings and reject unused bits before comparing a replay.

use crate::{Result, StoreError};
use ito_domain::{ExecutionId, ManifestId, SelectionKey, SelectionVersion, TaskId, TaskLimits};
use ito_ports::{
    acceptance::{QueueMove, TaskSetting},
    files::FilePreference,
};

pub(crate) fn encode(setting: TaskSetting) -> Result<(&'static str, Vec<u8>)> {
    let mut bytes = Vec::new();
    let kind = match setting {
        TaskSetting::Sharing(_) => return Err(StoreError::InvalidPlan),
        TaskSetting::Trackers(batch) => {
            bytes.extend(batch.count().to_be_bytes());
            bytes.extend(batch.tag());
            "trackers"
        }
        TaskSetting::Queue(movement) => {
            let (tag, anchor) = match movement {
                QueueMove::Front => (0, 0),
                QueueMove::Back => (1, 0),
                QueueMove::Before(task) => (2, i64::try_from(task.get())?),
            };
            bytes.push(tag);
            bytes.extend(anchor.to_be_bytes());
            "queue"
        }
        TaskSetting::Limits(caps) => {
            for cap in [caps.connections(), caps.download(), caps.upload()] {
                bytes.extend(cap.unwrap_or_default().to_be_bytes());
            }
            "limits"
        }
        TaskSetting::Files {
            execution,
            selection,
            first,
        } => {
            for value in [
                execution.get(),
                selection.manifest_id.get(),
                selection.selection_version.get(),
            ] {
                bytes.extend(i64::try_from(value)?.to_be_bytes());
            }
            if !valid(first.bytes()) {
                return Err(StoreError::InvalidPlan);
            }
            bytes.extend_from_slice(first.bytes());
            "files"
        }
    };
    Ok((kind, bytes))
}

fn valid(bits: &[u8]) -> bool {
    bits.len() == 32 || (bits.len() > 32 && bits.last() != Some(&0))
}

fn key<T>(bytes: &[u8], make: fn(u64) -> Option<T>) -> Result<T> {
    let field = bytes.try_into().map_err(|_| StoreError::Corrupt)?;
    u64::try_from(i64::from_be_bytes(field))
        .ok()
        .and_then(make)
        .ok_or(StoreError::Corrupt)
}

pub(crate) fn decode(kind: &str, bytes: &[u8]) -> Result<TaskSetting> {
    match (kind, bytes) {
        ("queue", [tag, anchor @ ..]) if anchor.len() == 8 => {
            let movement = match tag {
                0 if anchor == [0; 8] => QueueMove::Front,
                1 if anchor == [0; 8] => QueueMove::Back,
                2 => QueueMove::Before(key(anchor, TaskId::new)?),
                _ => return Err(StoreError::Corrupt),
            };
            Ok(TaskSetting::Queue(movement))
        }
        ("limits", bytes) if bytes.len() == 12 => {
            let limit = |field: [u8; 4]| {
                let value = u32::from_be_bytes(field);
                (value != 0).then_some(value)
            };
            let ([a, b, c], []) = bytes.as_chunks::<4>() else {
                return Err(StoreError::Corrupt);
            };
            let limits =
                TaskLimits::new(limit(*a), limit(*b), limit(*c)).ok_or(StoreError::Corrupt)?;
            Ok(TaskSetting::Limits(limits))
        }
        ("trackers", bytes) if bytes.len() == 34 => {
            let count = u16::from_be_bytes(bytes[..2].try_into().map_err(|_| StoreError::Corrupt)?);
            let tag = bytes[2..].try_into().map_err(|_| StoreError::Corrupt)?;
            Ok(TaskSetting::Trackers(
                ito_ports::sources::TrackerBatch::new(count, tag).ok_or(StoreError::Corrupt)?,
            ))
        }
        ("files", bytes) if bytes.get(24..).is_some_and(valid) => {
            let first = &bytes[24..];
            Ok(TaskSetting::Files {
                execution: key(&bytes[..8], ExecutionId::new)?,
                selection: SelectionKey {
                    manifest_id: key(&bytes[8..16], ManifestId::new)?,
                    selection_version: key(&bytes[16..24], SelectionVersion::new)?,
                },
                first: FilePreference::from_bytes(first),
            })
        }
        _ => Err(StoreError::Corrupt),
    }
}

#[test]
fn file_preferences_extend_only_through_the_last_set_byte() {
    let mut raw = vec![0; 24 + 12_500];
    raw[7] = 1;
    raw[15] = 2;
    raw[23] = 3;
    for length in [56, 57, 1049, raw.len()] {
        raw[length - 1] = 128;
        let setting = decode("files", &raw[..length]).expect("valid file priority");
        let (kind, bytes) = encode(setting).expect("encode");
        assert_eq!(kind, "files");
        assert_eq!(bytes, raw[..length]);
        raw[length - 1] = 0;
        assert_eq!(decode("files", &raw[..length]).is_ok(), length == 56);
    }
    assert!(decode("files", &raw[..55]).is_err());
}

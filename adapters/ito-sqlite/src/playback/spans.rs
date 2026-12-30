//! A large layout is expensive to decode per piece. Its coordinates are
//! immutable within one execution and profile, unlike selection or access.

use crate::{Result, StoreError, selection};
use ito_domain::{ExecutionId, FileId, FileSpan, ManifestId};
use rusqlite::Connection;
use std::{collections::VecDeque, sync::Mutex};

const CAPACITY: usize = 16;

/// One store keeps at most sixteen recently opened file spans. Eviction,
/// shutdown and restore discard only a lookup optimization. No entry owns
/// a physical pin or permits skipping any authorization query.
#[derive(Default)]
pub(crate) struct Spans(Mutex<VecDeque<(ExecutionId, FileSpan)>>);

impl Spans {
    pub(super) fn resolve(
        &self,
        db: &Connection,
        execution: ExecutionId,
        manifest: ManifestId,
        file: FileId,
    ) -> Result<FileSpan> {
        {
            let spans = self.0.lock().map_err(|_| StoreError::Closed)?;
            if let Some((_, span)) = spans.iter().find(|(owner, span)| {
                *owner == execution && span.manifest_id() == manifest && span.file_id() == file
            }) {
                return Ok(*span);
            }
        }
        // The ordinary reader serializes misses. Never keep the cache locked
        // while consulting SQLite or rebuilding the layout.
        let span = selection::span(db, execution, manifest, file)?;
        let mut spans = self.0.lock().map_err(|_| StoreError::Closed)?;
        if spans.len() == CAPACITY {
            spans.pop_front();
        }
        spans.push_back((execution, span));
        Ok(span)
    }
}

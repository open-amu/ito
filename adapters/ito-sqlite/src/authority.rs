//! The host manages grants. Commands can only exercise an existing grant.

mod window;
pub(crate) use window::Window;

use std::{num::NonZeroU32, sync::Arc};

use ito_domain::TaskId;
use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope, WindowId},
    store::{History, ProfileId, StoreEpoch},
};
use rusqlite::{Connection, params};

use crate::{Result, SqliteStore, StoreError};

pub(crate) fn identity(db: &Connection) -> Result<(ProfileId, StoreEpoch)> {
    let (profile, epoch): (u64, u64) = crate::reader::guard_row(
        db,
        "SELECT profile_id, store_epoch FROM store_meta WHERE singleton = 1",
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        ProfileId::new(profile).ok_or(StoreError::Corrupt)?,
        StoreEpoch::new(epoch).ok_or(StoreError::Corrupt)?,
    ))
}

pub(crate) fn check_history(db: &Connection, history: History) -> Result<()> {
    let (profile, epoch) = identity(db)?;
    if profile != history.profile {
        return Err(StoreError::WrongProfile);
    }
    if history.epoch != epoch {
        return Err(StoreError::WrongEpoch);
    }
    Ok(())
}

pub(crate) fn check(db: &Connection, scope: Scope) -> Result<()> {
    check_history(db, scope.history())?;
    let granted = db
        .prepare_cached(
            "SELECT 1 FROM principals WHERE principal_id=?1 AND authorization=?2 AND active=1",
        )?
        .exists(params![scope.principal.get(), scope.authorization.get()])?;
    if !granted {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}

pub(crate) fn owns(db: &Connection, scope: Scope, task: TaskId) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM operations WHERE task_id=?1 AND kind='create' AND principal_id=?2",
        )?
        .exists(params![task.get(), scope.principal.get()])?)
}

impl SqliteStore {
    /// Resolve the creator's current grant for a trusted profile worker.
    /// A missing task or inactive principal returns None. This read never
    /// issues or refreshes a grant. Each later access must recheck it.
    pub fn owner_scope(&self, history: History, task: TaskId) -> Result<Option<Scope>> {
        self.read(|db| {
            check_history(db, history)?;
            let mut query = db.prepare_cached(
                "SELECT principal_id,authorization FROM operations JOIN principals USING(principal_id)
                 WHERE kind='create' AND task_id=?1 AND active=1",
            )?;
            let mut rows = query.query([task.get()])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let scope = Scope {
                profile: history.profile,
                epoch: history.epoch,
                principal: PrincipalId::new(row.get(0)?).ok_or(StoreError::Corrupt)?,
                authorization: Authorization::new(row.get(1)?).ok_or(StoreError::Corrupt)?,
            };
            if rows.next()?.is_some() {
                return Err(StoreError::Corrupt);
            }
            Ok(Some(scope))
        })
    }

    /// Install a grant after host authentication. Every installation invalidates
    /// earlier scopes, including grants held across a revocation.
    pub fn authorize(&self, principal: PrincipalId) -> Result<Scope> {
        self.writer.transact(move |db| {
            let (profile, epoch) = identity(db)?;
            let version = db.query_row(
                "INSERT INTO principals VALUES (?1, 1, 1)
                 ON CONFLICT(principal_id) DO UPDATE SET authorization=authorization+1, active=1
                 RETURNING authorization",
                [i64::try_from(principal.get())?],
                |row| row.get(0),
            )?;
            let authorization = Authorization::new(version).ok_or(StoreError::Corrupt)?;
            Ok(Scope {
                profile,
                epoch,
                principal,
                authorization,
            })
        })
    }

    /// Advance the grant version and revoke access to both new commands and
    /// historical receipts in the same transaction.
    pub fn revoke(&self, principal: PrincipalId) -> Result<()> {
        self.writer.transact(move |db| {
            let changed = db.execute(
                "UPDATE principals SET active=0, authorization=authorization+1
                 WHERE principal_id=?1",
                [principal.get()],
            )?;
            if changed != 1 {
                return Err(StoreError::Unauthorized);
            }
            Ok(())
        })
    }

    /// Issue a window bound to this principal and storage history. The upper
    /// time bound is exclusive. Windows survive ordinary restarts.
    pub fn issue_window(&self, scope: Scope, ttl: NonZeroU32) -> Result<WindowId> {
        self.window(scope, ttl, Window::Independent)
    }

    pub(crate) fn window(&self, scope: Scope, ttl: NonZeroU32, kind: Window) -> Result<WindowId> {
        let clock = Arc::clone(&self.clock);
        self.writer.transact(move |db| {
            check(db, scope)?;
            let issued = i64::try_from(clock.now())?;
            if issued == 0 {
                return Err(StoreError::Configuration);
            }
            let expires = issued
                .checked_add(i64::from(ttl.get()))
                .ok_or(StoreError::OutOfRange)?;
            let pending = match kind {
                Window::Independent => false,
                Window::Add(previous) => {
                    if let Some(retained) = window::pending_add(db, scope, previous)? {
                        return Ok(retained);
                    }
                    true
                }
            };
            let serial = db.query_row(
                "INSERT INTO request_windows(principal_id,store_epoch,issued_at,expires_at,pending_add)
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING window_id",
                params![scope.principal.get(), scope.epoch.get(), issued, expires, pending],
                |r| r.get(0),
            )?;
            let window = WindowId { history: scope.history(), serial };
            if pending {
                window.request_id().map_err(|_| StoreError::OutOfRange)?;
            }
            Ok(window)
        })
    }
}

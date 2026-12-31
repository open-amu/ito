//! Pending additions can be discarded by the next caller. Reject any
//! link to an accepted command or a different host's reservation first.

use crate::{Result, StoreError};
use ito_ports::acceptance::WindowId;
use rusqlite::{Connection, params};

pub(super) fn validate(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM request_windows WHERE pending_add NOT IN (0,1)
         UNION ALL
         SELECT 1 FROM pending_add_requests w
           LEFT JOIN store_meta m ON m.singleton=1
           LEFT JOIN principals p USING(principal_id)
           LEFT JOIN identity_reservations r USING(window_id)
          WHERE w.store_epoch IS NOT m.store_epoch OR p.principal_id IS NULL
             OR w.issued_at<=0 OR w.expires_at-w.issued_at!=?1 OR w.window_id NOT BETWEEN 1 AND ?2
             OR EXISTS (SELECT 1 FROM receipts WHERE window_id=w.window_id)
             OR (r.identity IS NOT NULL AND (
                 r.principal_id!=w.principal_id OR r.request_id!=w.request_id
                 OR r.output_id IS NOT w.request_id OR r.expires_at!=w.expires_at
                 OR (r.identity >> 32)!=w.store_epoch))",
        )?
        .exists(params![WindowId::LOCAL_TTL.get(), u32::MAX])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

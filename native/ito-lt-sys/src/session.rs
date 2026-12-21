//! One Rust owner serializes all calls. Closing retires the generation so
//! neither later polls nor destruction can disturb a reused slot.

use super::{AlertPage, NativeError, alert::AlertStream, ffi};

/// Owns one of eight process-local slots and its offline libtorrent worker.
/// Up to 64 stats requests may be outstanding. The upstream queue threshold
/// is selected at open. Call [`Self::close`] to cancel pending work and join
/// the worker. Dropping a live owner performs the same synchronous cleanup.
/// A protocol violation closes the owner because consumed replies cannot be replayed.
///
/// ```
/// use ito_lt_sys::NativeSession;
/// fn inspect(session: &mut NativeSession) {
///     let _ = session.poll(1);
/// }
/// ```
/// ```compile_fail
/// use ito_lt_sys::NativeSession;
/// fn inspect(session: &mut NativeSession) {
///     let _ = session.poll(1);
///     session.live = None;
/// }
/// ```
pub struct NativeSession {
    live: Option<Live>,
}

struct Live {
    handle: ffi::Handle,
    stream: AlertStream,
}

impl NativeSession {
    /// Check both versions and start an offline worker. Choose a queue threshold
    /// in 1..=1024. If all slots are busy, close another owner before retrying.
    pub fn open(queue_limit: usize) -> Result<Self, NativeError> {
        let handle = ffi::Handle::open(queue_limit)?;
        Ok(Self {
            live: Some(Live {
                handle,
                stream: AlertStream::default(),
            }),
        })
    }

    /// Request an asynchronous stats sample. Poll to free capacity on
    /// [`NativeError::Busy`]. After loss, posting fails permanently but the
    /// copied alerts are still available until close.
    pub fn post_stats(&mut self) -> Result<(), NativeError> {
        self.call(|live| live.handle.post_stats())
    }

    /// Consume up to `capacity` alerts without waiting for a new arrival.
    /// Capacities outside 1..=64 consume nothing. Inspect loss even on empty pages.
    pub fn poll(&mut self, capacity: usize) -> Result<AlertPage, NativeError> {
        self.call(|live| {
            let mut records = [ffi::Alert::default(); ffi::MAX_PAGE];
            let output = records.get_mut(..capacity).ok_or(NativeError::Invalid)?;
            let batch = live.handle.poll(output)?;
            live.stream.decode(batch, output)
        })
    }

    /// Discard outstanding requests and alerts, revoke the handle and wait for
    /// shutdown. Further operations, including close, return [`NativeError::Stale`].
    pub fn close(&mut self) -> Result<(), NativeError> {
        let mut live = self.live.take().ok_or(NativeError::Stale)?;
        live.handle.close()
    }

    fn call<T>(
        &mut self,
        operation: impl FnOnce(&mut Live) -> Result<T, NativeError>,
    ) -> Result<T, NativeError> {
        let live = self.live.as_mut().ok_or(NativeError::Stale)?;
        let result = operation(live);
        if let Err(error) = result {
            match error {
                NativeError::PieceRecheckRequired
                | NativeError::Protocol
                | NativeError::Stale
                | NativeError::Version(_) => {
                    let _ = self.close();
                }
                // Failed can still leave copied alerts available after loss.
                NativeError::Invalid | NativeError::Busy | NativeError::Failed => {}
            }
        }
        result
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        if self.live.is_some() {
            let _ = self.close();
        }
    }
}

#[cfg(test)]
mod tests;

//! Keep the actual session, pull and shutdown paths in the audited Rust image.

use ito_lt_sys::{NativeError, NativeSession};

fn main() -> Result<(), NativeError> {
    let mut session = NativeSession::open(64)?;
    session.post_stats()?;
    // A nonblocking first poll may legitimately return an empty page.
    let page = session.poll(1)?;
    session.close()?;
    if page.loss_epoch() != 0 || page.more() {
        return Err(NativeError::Protocol);
    }
    Ok(())
}

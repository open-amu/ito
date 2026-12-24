//! A host may pace observations without holding the owner or its binding.

use super::{Availability, DriverError, FIRST_AVAILABLE, Format, poll, selected, wait_for_pieces};
use std::time::Duration;

#[test]
fn a_gated_transfer_coalesces_accepted_posts_and_retires_its_host_with_a_hint_pending() {
    let (mut seed, trial, _, task) = selected(Format::V1, Availability::Gated, 256);
    let mut other = trial.binding;
    other.id = ito_domain::BindingId::new(other.id.get() + 1).expect("other writer");
    assert!(matches!(
        trial.driver.transfer_waiter(other),
        Err(DriverError::Unauthorized)
    ));
    let register = || trial.driver.transfer_waiter(trial.binding);
    let mut host = register().expect("register");
    assert!(matches!(register(), Err(DriverError::Pending)));
    let first = trial.driver.pump(trial.binding).expect("first inspection");
    assert!(first.idle && !first.transferring);
    for _ in 0..64 {
        trial.driver.post_stats(trial.binding).expect("post");
    }
    assert_eq!(host.wait(Duration::ZERO), Ok(true));
    assert_eq!(
        trial.driver.post_stats(trial.binding),
        Err(DriverError::Pending)
    );
    assert_eq!(host.wait(Duration::ZERO), Ok(false));
    drop(host);

    let mut next = register().expect("new host");
    let observed = trial.driver.pump(trial.binding).expect("inspect");
    assert_eq!(observed.network_bytes, 0);
    assert!(observed.checked && !observed.transferring);
    assert_eq!(trial.driver.start_transfer(&task), Ok(()));
    let received = wait_for_pieces(&trial, FIRST_AVAILABLE..FIRST_AVAILABLE + 1);
    assert!(received.transferring);
    assert_eq!(received.network_bytes, super::PIECE as u64);
    // Transfer start and verification can share a single pending hint.
    assert_eq!(next.wait(Duration::ZERO), Ok(true));
    assert_eq!(next.wait(Duration::ZERO), Ok(false));
    seed.publish_remaining();
    poll("owner signal without pumping", || {
        next.wait(Duration::MAX).expect("live").then_some(())
    });
    let complete = wait_for_pieces(&trial, Format::V1.selected_pieces());
    assert!(complete.network_bytes > received.network_bytes);
    Format::V1.check_download(&trial.directory);
    trial.driver.post_stats(trial.binding).expect("pending");
    trial.drain();
    assert!(matches!(register(), Err(DriverError::Closed)));
    assert_eq!(next.wait(Duration::ZERO), Err(DriverError::Closed));
    trial.release();
    seed.close();
}

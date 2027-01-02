//! A locally unavailable endpoint must converge on an observed closed
//! assignment instead of consuming every new preparation sequence.

use ito_ports::network::NetworkHold;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::backend::transfer) struct Cooldown {
    failure: Option<(Instant, Scope)>,
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Transport,
    Listener,
    Mapping,
}

impl Cooldown {
    pub(super) fn fail(&mut self, now: Instant, scope: Scope) {
        self.failure = Some((now, scope));
    }

    // An old gateway's refusal cannot certify a new attempt as failed.
    // An exact replay of the old choice is not an endpoint change.
    pub(super) fn endpoint_changed(&mut self) {
        if let Some((_, Scope::Mapping)) = self.failure {
            self.failure = None;
        }
    }

    pub(super) fn hold(
        &self,
        now: Instant,
        listener: Option<&crate::ListenerConfig>,
    ) -> Option<NetworkHold> {
        let delay = self.remaining(now)?;
        match self.failure?.1 {
            Scope::Transport => Some(NetworkHold::Cooldown(delay)),
            Scope::Listener => listener.map(|_| NetworkHold::ListenerUnavailable(delay)),
            Scope::Mapping => listener
                .filter(|c| c.mapping_enabled())
                .map(|_| NetworkHold::MappingUnavailable(delay)),
        }
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.failure?.0);
        let delay = Duration::from_secs(30).saturating_sub(elapsed);
        (!delay.is_zero()).then_some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mapping_hold_never_delays_the_same_listener_without_its_gateway() {
        use crate::ListenerConfig;
        let now = Instant::now();
        let mut cooldown = Cooldown::default();
        let local = ListenerConfig::new([10, 0, 0, 2].into(), std::num::NonZeroU32::MIN, 25000)
            .expect("listener");
        let mapped = local
            .clone()
            .with_mapping([10, 0, 0, 1].into())
            .expect("gateway");
        cooldown.fail(now, Scope::Mapping);
        assert_eq!(
            cooldown.hold(now, Some(&mapped)),
            Some(NetworkHold::MappingUnavailable(Duration::from_secs(30)))
        );
        assert_eq!(cooldown.hold(now, Some(&local)), None);
        assert_eq!(cooldown.hold(now, None), None);
        assert_eq!(
            cooldown.hold(now + Duration::from_secs(30), Some(&mapped)),
            None
        );
    }

    #[test]
    fn replacing_the_endpoint_only_releases_the_old_mapping_failure() {
        let mut cooldown = Cooldown::default();
        let now = Instant::now();
        for scope in [Scope::Transport, Scope::Listener] {
            cooldown.fail(now, scope);
            cooldown.endpoint_changed();
            assert_eq!(cooldown.remaining(now), Some(Duration::from_secs(30)));
        }
        cooldown.fail(now, Scope::Mapping);
        cooldown.endpoint_changed();
        assert_eq!(cooldown.remaining(now), None);
    }

    #[test]
    fn a_new_failure_restarts_the_interval_and_only_expiry_allows_another_grant() {
        let now = Instant::now();
        let mut cooldown = Cooldown::default();
        assert_eq!(cooldown.remaining(now), None);
        cooldown.fail(now, Scope::Transport);
        let duration = Duration::from_secs(30);
        let deadline = now + duration;
        assert_eq!(
            cooldown.hold(now, None),
            Some(NetworkHold::Cooldown(duration))
        );
        let tick = Duration::from_nanos(1);
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline - tick), Some(tick));
        assert_eq!(cooldown.remaining(deadline), None);
        let listener =
            crate::ListenerConfig::new([10, 0, 0, 2].into(), std::num::NonZeroU32::MIN, 25000)
                .expect("listener");
        cooldown.fail(now, Scope::Listener);
        assert_eq!(
            cooldown.hold(now, Some(&listener)),
            Some(NetworkHold::ListenerUnavailable(duration))
        );
        assert_eq!(cooldown.hold(now, None), None);
        assert_eq!(cooldown.hold(deadline, Some(&listener)), None);
        cooldown.fail(deadline, Scope::Transport);
        assert_eq!(
            cooldown.hold(deadline, None),
            Some(NetworkHold::Cooldown(duration))
        );
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline), Some(duration));
        assert_eq!(cooldown.remaining(deadline + duration), None);
    }
}

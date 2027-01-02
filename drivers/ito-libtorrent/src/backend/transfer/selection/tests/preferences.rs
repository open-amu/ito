//! The metainfo session has a real picker and no peer or tracker address.
//! Inspect it independently of the driver's receipt and publication.

use super::*;
use ito_domain::{
    ControlVersion, NetworkCapabilities, NetworkCapability, NetworkContext, NetworkLimits,
    NetworkPolicy, NetworkSettings, Revision, SourcePrivacy,
};
use ito_ports::{
    files::FilePreference,
    network::{NetworkAction, NetworkDriver, NetworkInspection, NetworkSequence, NetworkStage},
};

fn writer(installs: usize) -> Writer {
    Writer::new(
        Fault::Ticket(Ticket::Write, StoreFailure::Unauthorized),
        Arc::from(&b"a"[..]),
        Arc::new(Gate::new(installs)),
    )
}

fn prepare(
    history: History,
    binding: Binding,
    version: u64,
    first: FilePreference,
) -> NetworkAction {
    let all = NetworkCapabilities::ALL;
    let open = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(4), Some(128), Some(64)).expect("limits"),
    )
    .expect("outbound TCP");
    NetworkAction {
        history,
        binding,
        sequence: NetworkSequence::new(2 * version - 1).expect("sequence"),
        stage: NetworkStage::Prepare(NetworkSettings::CLOSED),
        control_version: ControlVersion::new(version).expect("control"),
        revision: Revision::new(version).expect("revision"),
        policy: NetworkPolicy::initial()
            .configure(open, Default::default())
            .expect("policy")
            .expect("changed"),
        context: NetworkContext {
            build: all,
            driver: all,
            probe: all,
            source: all,
            user: all,
            privacy: SourcePrivacy::Public,
            output_authorized: true,
        },
        transfer: ito_ports::network::TransferSettings {
            first,
            ..Default::default()
        },
    }
}

fn observed(driver: &Libtorrent<Writer>, action: &NetworkAction) {
    assert!(matches!(driver.inspect_network(action),
        NetworkInspection::Observed(view) if view.action == *action && view.actual == action.settings()));
}

fn activate(driver: &Libtorrent<Writer>, mut request: NetworkAction) -> NetworkAction {
    driver.apply_network(&request);
    observed(driver, &request);
    assert!(request.needs_activation());
    request.stage = NetworkStage::Activate(request.sequence);
    request.sequence = NetworkSequence::new(request.sequence.get() + 1).expect("sequence");
    driver.apply_network(&request);
    request
}

fn inspect(driver: &Libtorrent<Writer>, binding: Binding, first: u8) {
    assert_eq!(
        driver
            .call(move |owner| owner
                .lifetime
                .access(binding)
                .expect("same writer")
                .native
                .inspect_preferences(&[first]))
            .expect("owner"),
        Ok(true)
    );
}

#[test]
fn activation_promotes_and_restores_the_same_writer_without_reselection() {
    let (driver, pause, selection) = selected(writer(1), SINGLE_BYTE);
    let first = FilePreference::new(selection.files(), selection.files()).expect("preference");
    let before = driver.pump(pause.binding).expect("before");
    let open = activate(&driver, prepare(pause.history, pause.binding, 1, first));
    inspect(&driver, pause.binding, 1);
    observed(&driver, &open);
    observed(&driver, &open);
    let next = activate(
        &driver,
        prepare(pause.history, pause.binding, 2, FilePreference::default()),
    );
    driver.apply_network(&open);
    assert_eq!(driver.inspect_network(&open), NetworkInspection::Pending);
    observed(&driver, &next);
    inspect(&driver, pause.binding, 0);
    assert_eq!(driver.pump(pause.binding), Ok(before));
    driver.close().expect("close");
}

#[test]
fn a_continuous_edit_refuses_an_invalid_picker_and_withdraws_the_old_route() {
    let (driver, pause, _) = selected(writer(1), SINGLE_BYTE);
    let (history, binding) = (pause.history, pause.binding);
    let old = activate(
        &driver,
        prepare(history, binding, 1, FilePreference::default()),
    );
    observed(&driver, &old);
    let mut invalid = prepare(history, binding, 2, FilePreference::from_bytes([1; 32]));
    invalid.transfer.continuous_from = Some(old.control_version);
    invalid.stage = NetworkStage::Prepare(old.settings());
    driver.apply_network(&invalid);
    driver.apply_network(&old);
    assert_eq!(
        driver.inspect_network(&invalid),
        NetworkInspection::Fenced(invalid)
    );
    assert_eq!(driver.inspect_network(&old), NetworkInspection::Fenced(old));
    inspect(&driver, binding, 0);
    let next = activate(
        &driver,
        prepare(history, binding, 3, FilePreference::default()),
    );
    observed(&driver, &next);
    driver.close().expect("close");
}

#[test]
fn private_queue_and_picker_edits_keep_upload_and_require_fresh_site_authority() {
    use ito_domain::NetworkCapability::{HttpsTracker, OutboundTcp};
    use ito_ports::network::{TrackerDriver, TrackerError, TrackerSlot};
    use std::num::NonZeroU16;

    let mut metadata = SINGLE_BYTE[..SINGLE_BYTE.len() - 2].to_vec();
    metadata.extend_from_slice(b"7:privatei1eee");
    let (driver, pause, choice) =
        select_first(bind(writer(1), |session, history, download, manifest| {
            Libtorrent::with_private_trackers(
                session,
                history,
                download,
                manifest,
                metadata.clone(),
                64,
            )
        }));
    let (history, binding) = (pause.history, pause.binding);
    let mut request = prepare(history, binding, 1, FilePreference::default());
    let open = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        request.effective().settings().limits().expect("limits"),
    )
    .expect("site");
    request.context.privacy = SourcePrivacy::Private;
    request.policy = NetworkPolicy::initial()
        .configure(open, Default::default())
        .expect("policy")
        .expect("changed");
    let mut current = activate(&driver, request);
    observed(&driver, &current);
    let site = TrackerSlot::Initial(NonZeroU16::MIN);
    let other = TrackerSlot::Initial(NonZeroU16::new(2).expect("other"));
    assert_eq!(driver.select_private_tracker(&current, site), Ok(()));
    // A repeated configuration revokes this gate even without a single
    // peer. No address or external service is needed to detect churn.
    driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("writer");
            live.native.start_transfer().expect("start");
            live.native.set_upload(true).expect("grant");
        })
        .expect("owner");
    let uploading = || driver.swarm(binding).expect("upload").upload_enabled;
    assert!(uploading());
    let start = current.control_version;
    let first = FilePreference::new(choice.files(), choice.files()).expect("first");
    for (version, preference, flag) in [(2, FilePreference::default(), 0), (3, first, 1)] {
        let mut next = prepare(history, binding, version, preference);
        next.transfer.continuous_from = Some(start);
        next.stage = NetworkStage::Prepare(open);
        next.policy = current.policy.clone();
        next.context = current.context;
        driver.apply_network(&next);
        driver.apply_network(&next);
        driver.apply_network(&current);
        assert_eq!(driver.inspect_network(&current), NetworkInspection::Pending);
        for action in [&current, &next] {
            assert_eq!(
                driver.select_private_tracker(action, site),
                Err(TrackerError::Cancelled)
            );
        }
        assert!(uploading());
        inspect(&driver, binding, flag);
        observed(&driver, &next);
        driver.private_tracker_failed(&current, site);
        assert_eq!(
            driver.select_private_tracker(&next, other),
            Err(TrackerError::Forbidden)
        );
        assert_eq!(driver.select_private_tracker(&next, site), Ok(()));
        current = next;
    }
    driver.private_tracker_failed(&current, site);
    assert_eq!(
        driver.select_private_tracker(&current, other),
        Err(TrackerError::Cancelled)
    );
    assert_eq!(
        driver.inspect_network(&current),
        NetworkInspection::Fenced(current)
    );
    assert!(!uploading());
    driver.close().expect("close");
}

#[test]
fn a_queue_edit_keeps_the_dht_permit_but_a_policy_round_trip_cannot() {
    use crate::{DhtStatus, DiscoveryConfig};
    use ito_domain::NetworkCapability::{Dht, OutboundTcp};

    let service = DiscoveryConfig::pending();
    let (driver, pause, _) =
        select_first(bind(writer(1), |session, history, download, manifest| {
            Libtorrent::with_trackers(
                session,
                history,
                download,
                manifest,
                SINGLE_BYTE.to_vec(),
                64,
            )?
            .with_discovery(service.clone())
        }));
    let (history, binding) = (pause.history, pause.binding);
    let mut request = prepare(history, binding, 1, FilePreference::default());
    let open = NetworkSettings::new(
        [OutboundTcp, Dht].into(),
        request.effective().settings().limits().expect("limits"),
    )
    .expect("dht");
    request.policy = NetworkPolicy::initial()
        .configure(open, Default::default())
        .expect("policy")
        .expect("changed");
    let old = activate(&driver, request);
    observed(&driver, &old);
    assert_eq!(service.family_status(false), Some(DhtStatus::Waiting));
    let mut queue = prepare(history, binding, 2, FilePreference::default());
    queue.transfer.continuous_from = Some(old.control_version);
    queue.stage = NetworkStage::Prepare(open);
    queue.policy = old.policy.clone();
    driver.apply_network(&queue);
    assert_eq!(driver.inspect_network(&old), NetworkInspection::Pending);
    assert_eq!(service.family_status(false), Some(DhtStatus::Waiting));
    assert_eq!(service.family_status(true), None);
    observed(&driver, &queue);
    let mut changed = prepare(history, binding, 3, FilePreference::default());
    changed.transfer = queue.transfer.clone();
    changed.stage = NetworkStage::Prepare(open);
    changed.policy = queue
        .policy
        .configure(NetworkSettings::CLOSED, Default::default())
        .expect("close")
        .expect("changed")
        .configure(open, Default::default())
        .expect("restore")
        .expect("changed");
    assert_eq!(changed.settings(), queue.settings());
    driver.apply_network(&changed);
    assert_eq!(
        driver.inspect_network(&changed),
        NetworkInspection::Fenced(changed)
    );
    assert_eq!(service.family_status(false), None);
    driver.close().expect("close");
}

#[test]
fn lost_activation_does_not_reapply_a_missing_preference_or_confirm_transfer() {
    let (driver, pause, selection) = selected(writer(1), SINGLE_BYTE);
    let first = FilePreference::new(selection.files(), selection.files()).expect("preference");
    let open = activate(&driver, prepare(pause.history, pause.binding, 1, first));
    driver
        .call(move |owner| {
            owner
                .lifetime
                .access(pause.binding)
                .expect("same writer")
                .native
                .prefer_files(&[0])
        })
        .expect("owner")
        .expect("lost preference");
    driver.apply_network(&open);
    inspect(&driver, pause.binding, 0);
    assert_eq!(
        driver.inspect_network(&open),
        NetworkInspection::Inconsistent
    );
    assert_eq!(
        driver.inspect_network(&open),
        NetworkInspection::Fenced(open)
    );
    driver.close().expect("close");
}

#[test]
fn an_uninstalled_choice_accepts_closure_but_no_file_preference() {
    let (driver, binding, history) = bound(writer(0), SINGLE_BYTE);
    settled(&driver, binding);
    let first = FilePreference::from_bytes([1; 32]);
    let open = activate(&driver, prepare(history, binding, 1, first));
    assert_eq!(
        driver.inspect_network(&open),
        NetworkInspection::Fenced(open)
    );
    let ordinary = activate(
        &driver,
        prepare(history, binding, 2, FilePreference::default()),
    );
    observed(&driver, &ordinary);
    driver.close().expect("close");
}

#[test]
fn a_paused_recheck_fences_the_old_send_and_accepts_a_fresh_order_after_resume() {
    let (driver, pause, choice) = selected(writer(2), SINGLE_BYTE);
    let (history, binding) = (pause.history, pause.binding);
    let first = FilePreference::new(choice.files(), choice.files()).expect("first");
    let old = activate(&driver, prepare(history, binding, 1, first.clone()));
    observed(&driver, &old);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    driver.apply_network(&old);
    assert_eq!(driver.inspect_network(&old), NetworkInspection::Fenced(old));
    let next = choice.for_recheck(choice.key()).expect("recheck");
    let change = Action {
        id: NonZeroU64::new(3).expect("action"),
        kind: ActionKind::Select(next.key()),
        ..pause
    };
    driver.select(change, &next, Pins);
    wait(|| {
        matches!(
            driver.inspect_control(change, PAGE).outcome,
            Outcome::Selected { .. }
        )
        .then_some(())
    });
    inspect(&driver, binding, 0);
    let blocked = activate(&driver, prepare(history, binding, 3, first.clone()));
    assert_eq!(
        driver.inspect_network(&blocked),
        NetworkInspection::Fenced(blocked)
    );
    inspect(&driver, binding, 0);
    let resume = Action {
        id: NonZeroU64::new(4).expect("resume"),
        kind: ActionKind::Resume,
        ..pause
    };
    driver.control(resume, PAGE);
    wait(|| (driver.inspect_control(resume, PAGE).outcome == Outcome::Applied).then_some(()));
    let approved = activate(&driver, prepare(history, binding, 4, first));
    observed(&driver, &approved);
    inspect(&driver, binding, 1);
    driver.close().expect("close");
}

#[test]
fn out_of_selection_positions_cannot_authorize_a_transport_or_delay_a_valid_change() {
    let (driver, pause, _) = selected(writer(1), SINGLE_BYTE);
    let invalid = FilePreference::from_bytes([1; 32]);
    let denied = activate(&driver, prepare(pause.history, pause.binding, 1, invalid));
    assert_eq!(
        driver.inspect_network(&denied),
        NetworkInspection::Fenced(denied)
    );
    inspect(&driver, pause.binding, 0);
    let current = activate(
        &driver,
        prepare(pause.history, pause.binding, 2, FilePreference::default()),
    );
    observed(&driver, &current);
    driver.close().expect("close");
}

#[test]
fn inhibition_cannot_let_a_new_sequence_exchange_preferences_without_new_intent() {
    let (driver, pause, selection) = selected(writer(1), SINGLE_BYTE);
    let first = FilePreference::new(selection.files(), selection.files()).expect("preference");
    let open = activate(&driver, prepare(pause.history, pause.binding, 1, first));
    observed(&driver, &open);
    driver.inhibit_network(pause.binding);
    let mut swapped = prepare(pause.history, pause.binding, 2, FilePreference::default());
    swapped.control_version = open.control_version;
    driver.apply_network(&swapped);
    assert_eq!(
        driver.inspect_network(&swapped),
        NetworkInspection::Fenced(swapped)
    );
    let successor = activate(
        &driver,
        prepare(pause.history, pause.binding, 3, FilePreference::default()),
    );
    observed(&driver, &successor);
    inspect(&driver, pause.binding, 0);
    driver.close().expect("close");
}

#[test]
fn a_preparation_before_selection_cannot_promote_a_file_after_installation() {
    let (driver, binding, history) = bound(writer(1), SINGLE_BYTE);
    let layout = settled(&driver, binding);
    let payload = FileId::new(1).expect("payload");
    let choice = Selection::new(&layout, layout.manifest_id(), &[payload]).expect("choice");
    let first = FilePreference::new(choice.files(), &[payload]).expect("first");
    let old = prepare(history, binding, 1, first.clone());
    driver.apply_network(&old);
    observed(&driver, &old);
    let select = Action {
        history,
        binding,
        id: NonZeroU64::MIN,
        kind: ActionKind::Select(choice.key()),
        legacy_stop_attempt: None,
    };
    driver.select(select, &choice, Pins);
    wait(|| {
        matches!(
            driver.inspect_control(select, PAGE).outcome,
            Outcome::Selected { .. }
        )
        .then_some(())
    });
    let late = NetworkAction {
        stage: NetworkStage::Activate(old.sequence),
        sequence: NetworkSequence::new(2).expect("sequence"),
        ..old
    };
    driver.apply_network(&late);
    assert_eq!(
        driver.inspect_network(&late),
        NetworkInspection::Fenced(late)
    );
    inspect(&driver, binding, 0);
    let current = activate(&driver, prepare(history, binding, 2, first));
    observed(&driver, &current);
    inspect(&driver, binding, 1);
    driver.close().expect("close");
}

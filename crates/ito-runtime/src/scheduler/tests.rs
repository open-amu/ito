//! A smaller profile may replay a choice without admitting work that its
//! driver can never send. Only competing reservations justify a retry.

mod drain;
mod sending;

use super::{Capacity, Limits, REQUEST_BYTES, Scheduler};
use crate::files::selection_bytes;
use ito_domain::{
    ControlVersion, Download, ExecutionId, InstanceEpoch, InstanceId, ManifestId, OutputId,
    RequestId, Revision, SelectionKey, SelectionVersion, Session, SourceId, Task, TaskId,
};
use ito_ports::{
    acceptance::{
        Authorization, Command, OperationId, PrincipalId, Receipt, Request, Scope, Select, WindowId,
    },
    control::ActionKind,
    files::{FileIdentity, Manifest, SelectionAdmission},
    store::{ProfileId, StoreEpoch, StoreFailure},
};
use std::num::NonZeroU64;

fn budget(ordinary: usize) -> Scheduler {
    let reserve = Capacity {
        messages: 1,
        bytes: 4096,
    };
    let total = Capacity {
        messages: 4,
        bytes: ordinary + reserve.bytes,
    };
    Scheduler::new(Limits::new(total, reserve, 2).expect("profile"))
}

fn request() -> Request {
    let scope = Scope {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("history"),
        principal: PrincipalId::new(3).expect("principal"),
        authorization: Authorization::new(4).expect("grant"),
    };
    Request {
        scope,
        window: WindowId {
            history: scope.history(),
            serial: NonZeroU64::MIN,
        },
        command: Command::Select(Select {
            request: RequestId::new(5).expect("request"),
            task: TaskId::new(6).expect("task"),
            expected: ControlVersion::INITIAL,
        }),
    }
}

fn fresh(task: TaskId, instance: InstanceId) -> SelectionAdmission {
    let task = Task::new(
        task,
        ExecutionId::new(7).expect("execution"),
        Session {
            instance,
            epoch: InstanceEpoch::new(8).expect("session"),
        },
        Download {
            source: SourceId::new(9).expect("source"),
            output: OutputId::new(10).expect("output"),
        },
    );
    SelectionAdmission::Fresh {
        task: Box::new(task),
        base: Manifest {
            root: FileIdentity::new(11).expect("root"),
            container: FileIdentity::new(12).expect("container"),
            artifacts: Vec::new(),
        },
        existing: Vec::new(),
        names: None,
    }
}

#[test]
fn a_replay_needs_only_the_command_budget_even_when_new_choices_cannot_fit() {
    let request = request();
    let Command::Select(command) = request.command else {
        panic!("selection")
    };
    let replay = SelectionAdmission::Replay(Receipt {
        request: command.request,
        window: request.window,
        epoch: request.scope.epoch,
        operation: OperationId::new(13).expect("operation"),
        task: command.task,
        control_version: ControlVersion::new(2).expect("accepted"),
        revision: Revision::new(4).expect("revision"),
        sequence: NonZeroU64::MIN,
    });
    let input = selection_bytes(1).expect("layout");
    let bytes = REQUEST_BYTES + input;
    let small = budget(bytes - 1);
    assert_eq!(
        small.request(&request, input).err(),
        Some(StoreFailure::OutOfRange)
    );
    assert_eq!(small.usage(), Ok(Capacity::default()));
    let exact = budget(bytes);
    let permit = exact.request(&request, input).expect("exact command");
    assert_eq!(permit.check_selection_budget(&replay, 1), Ok(()));
    assert_eq!(
        permit.check_selection_budget(&SelectionAdmission::Missing, 1),
        Ok(())
    );
    assert_eq!(exact.usage(), Ok(Capacity { messages: 1, bytes }));
    assert_eq!(
        exact.request(&request, input).err(),
        Some(StoreFailure::Busy)
    );
    drop(permit);
    assert!(exact.request(&request, input).is_ok());
    assert_eq!(exact.usage(), Ok(Capacity::default()));
}

#[test]
fn fresh_admission_checks_the_larger_phase_without_holding_two_reservations() {
    let request = request();
    let Command::Select(command) = request.command else {
        panic!("selection")
    };
    let instance = InstanceId::new(14).expect("instance");
    let admission = fresh(command.task, instance);
    let action = ActionKind::Select(SelectionKey {
        manifest_id: ManifestId::new(15).expect("manifest"),
        selection_version: SelectionVersion::INITIAL,
    });
    let input = selection_bytes(1).expect("layout");
    let command_bytes = REQUEST_BYTES + input;
    let reference = Scheduler::default();
    let send = reference.control(instance, action, 1).expect("driver call");
    let send_bytes = reference.usage().expect("call reservation").bytes;
    drop(send);
    assert!(send_bytes > command_bytes);
    let small = budget(send_bytes - 1);
    let permit = small.request(&request, input).expect("command fits");
    assert_eq!(
        permit.check_selection_budget(&admission, 1),
        Err(StoreFailure::OutOfRange)
    );
    drop(permit);
    assert_eq!(
        small.control(instance, action, 1).err(),
        Some(StoreFailure::OutOfRange)
    );
    assert_eq!(small.usage(), Ok(Capacity::default()));

    let exact = budget(send_bytes);
    let permit = exact.request(&request, input).expect("command fits");
    assert_eq!(permit.check_selection_budget(&admission, 1), Ok(()));
    assert_eq!(exact.usage().expect("command only").bytes, command_bytes);
    assert_eq!(
        exact.control(instance, action, 1).err(),
        Some(StoreFailure::Busy)
    );
    drop(permit);
    let send = exact.control(instance, action, 1).expect("exact dispatch");
    assert_eq!(exact.usage().expect("dispatch only").bytes, send_bytes);
    drop(send);
    assert_eq!(exact.usage(), Ok(Capacity::default()));
}

#[test]
fn an_impossible_charge_stays_out_of_range_even_when_another_call_is_active() {
    let scheduler = budget(4096);
    let mut permit = scheduler.ordinary(4095).expect("initial request");
    let other = scheduler.ordinary(1).expect("competing charge");
    let full = scheduler.usage().expect("full");
    assert_eq!(permit.charge(1), Err(StoreFailure::Busy));
    assert_eq!(permit.charge(2), Err(StoreFailure::OutOfRange));
    assert_eq!(
        scheduler.ordinary(4097).err(),
        Some(StoreFailure::OutOfRange)
    );
    assert_eq!(scheduler.urgent(8193).err(), Some(StoreFailure::OutOfRange));
    assert_eq!(scheduler.usage(), Ok(full));
    drop(other);
    assert_eq!(permit.charge(1), Ok(()));
    assert_eq!(permit.charge(1), Err(StoreFailure::OutOfRange));
    drop(permit);
    assert!(scheduler.urgent(8192).is_ok());
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_single_slot_writer_can_stop_between_recheck_turns_even_with_a_full_workspace() {
    let reserve = Capacity {
        messages: 1,
        bytes: 4096,
    };
    let total = Capacity {
        messages: 2,
        bytes: 8192,
    };
    let scheduler = Scheduler::new(Limits::new(total, reserve, 1).expect("one slot"));
    let instance = InstanceId::new(7).expect("instance");
    let workspace = scheduler.ordinary(4096).expect("all ordinary bytes");
    let turn = workspace.driver_turn(instance).expect("poll");
    assert!(matches!(
        scheduler.control(instance, ActionKind::Stop, 1),
        Err(StoreFailure::Busy)
    ));
    drop(turn);
    let stop = scheduler
        .control(instance, ActionKind::Stop, 1)
        .expect("urgent stop");
    assert!(matches!(
        workspace.driver_turn(instance),
        Err(StoreFailure::Busy)
    ));
    drop(stop);
    drop(workspace.driver_turn(instance).expect("recheck"));
    scheduler.seal().expect("close");
    assert!(matches!(
        workspace.driver_turn(instance),
        Err(StoreFailure::Closed)
    ));
    drop(workspace);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn shutdown_reserves_locks_once_and_rejects_a_permanently_oversized_flush() {
    let scheduler = budget(4096);
    assert_eq!(scheduler.check_writers(4), Ok(()));
    assert_eq!(scheduler.check_writers(5), Err(StoreFailure::OutOfRange));
    assert!(matches!(
        scheduler.shutdown_budget(0),
        Err(StoreFailure::Busy)
    ));
    let active = scheduler.urgent(1).expect("in-flight stop");
    scheduler.seal().expect("stop admission");
    assert!(matches!(
        scheduler.shutdown_budget(0),
        Err(StoreFailure::Busy)
    ));
    drop(active);
    assert!(matches!(
        scheduler.shutdown_budget(8193),
        Err(StoreFailure::OutOfRange)
    ));
    let final_pass = scheduler.shutdown_budget(4097).expect("reserved guards");
    assert!(matches!(
        scheduler.shutdown_budget(1),
        Err(StoreFailure::Busy)
    ));
    assert!(matches!(scheduler.ordinary(1), Err(StoreFailure::Closed)));
    assert!(matches!(
        final_pass.workspace.ordinary(4096),
        Err(StoreFailure::OutOfRange)
    ));
    let permit = final_pass
        .workspace
        .ordinary(4095)
        .expect("exact remainder");
    assert_eq!(final_pass.workspace.usage().expect("usage").bytes, 8192);
    drop(permit);
    drop(final_pass);
    assert!(scheduler.shutdown_budget(8192).is_ok());
}

#[test]
fn one_export_leaves_room_for_its_own_direct_group_and_an_urgent_stop() {
    let scheduler = Scheduler::default();
    let baseline = scheduler.usage().expect("ledger");
    let copy = scheduler.export_slot().expect("copy");
    assert!(matches!(scheduler.export_slot(), Err(StoreFailure::Busy)));
    let scratch = scheduler
        .ordinary(selection_bytes(crate::files::ENVELOPE_TOKENS).expect("whole selection"))
        .expect("direct reader");
    let stop = scheduler.urgent(512 * 1024).expect("stop");
    drop((scratch, stop));
    assert!(
        !scheduler
            .drain(std::time::Duration::ZERO)
            .expect("copy still held")
    );
    drop(copy);
    assert_eq!(scheduler.usage(), Ok(baseline));
    let _next = scheduler.export_slot().expect("release");
}

#[test]
fn a_preference_pays_for_its_variable_operand_only_once() {
    use ito_domain::FileId;
    use ito_ports::{
        acceptance::{ConfigureTask, TaskSetting},
        files::FilePreference,
    };
    let mut request = request();
    let Command::Select(select) = request.command else {
        panic!("select")
    };
    let ids = (1..=100_000)
        .map(|i| FileId::new(i).expect("file"))
        .collect::<Vec<_>>();
    let first = FilePreference::new(&ids, &[ids[99_999]]).expect("last member");
    let bytes = REQUEST_BYTES + first.bytes().len();
    request.command = Command::ConfigureTask(ConfigureTask {
        request: select.request,
        expected: select.expected,
        task: select.task,
        setting: TaskSetting::Files {
            execution: ExecutionId::new(7).expect("execution"),
            selection: SelectionKey {
                manifest_id: ManifestId::new(8).expect("manifest"),
                selection_version: SelectionVersion::INITIAL,
            },
            first,
        },
    });
    let scheduler = budget(bytes);
    let permit = scheduler.request(&request, 0).expect("exact");
    assert_eq!(scheduler.usage().expect("charged").bytes, bytes);
    assert_eq!(
        budget(bytes - 1).request(&request, 0).err(),
        Some(StoreFailure::OutOfRange)
    );
    drop(permit);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_large_layout_cannot_give_small_messages_a_larger_queue() {
    let scheduler = Scheduler::default();
    let ordinary = (5 << 20) + 3 * ito_ports::checkpoint::MAX_PIECES - (512 << 10);
    let small = scheduler.ordinary(ordinary).expect("message budget");
    assert!(matches!(scheduler.ordinary(1), Err(StoreFailure::Busy)));
    let bulk = scheduler
        .ordinary(selection_bytes(crate::files::ENVELOPE_TOKENS).expect("pins"))
        .expect("file workspace");
    let stop = scheduler.urgent(512 << 10).expect("reserved stop");
    assert!(matches!(scheduler.urgent(1), Err(StoreFailure::Busy)));
    assert!(matches!(
        scheduler.ordinary(selection_bytes(crate::files::ENVELOPE_TOKENS).expect("pins")),
        Err(StoreFailure::Busy)
    ));
    drop((bulk, small, stop));
    let mut checkpoint = scheduler.ordinary(1024).expect("checkpoint");
    checkpoint.charge(ordinary).expect("grow to a large layout");
    let other = scheduler.ordinary(ordinary).expect("original lane freed");
    assert_eq!(
        scheduler.usage().expect("all charges").bytes,
        ordinary * 2 + 1024
    );
    drop((checkpoint, other));
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_wide_recheck_does_not_block_another_layout_or_a_small_selection() {
    let scheduler = Scheduler::default();
    let checks = (0..8)
        .map(|_| scheduler.ordinary(24 << 20).expect("live recheck"))
        .collect::<Vec<_>>();
    let action = ActionKind::Select(SelectionKey {
        manifest_id: ManifestId::new(1).expect("mapping"),
        selection_version: SelectionVersion::INITIAL,
    });
    let instance = InstanceId::new(7).expect("instance");
    let dispatch = scheduler
        .control(instance, action, 1)
        .expect("independent selection");
    drop(dispatch);
    let direct = scheduler
        .ordinary(selection_bytes(8193).expect("pins"))
        .expect("direct read");
    drop((checks, direct));
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    let tight = budget(8 << 20);
    assert!(tight.control(instance, action, 1).is_ok());
}

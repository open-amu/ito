//! Shared wire format for the restart fixture's two independent processes.
//! The writer treats an attempt as an opaque key and never opens the control DB.

use ito_domain::{
    Attempt, CreateAttempt, Download, Execution, ExecutionId, Generation, InstanceEpoch,
    InstanceId, OutputId, Session, TaskId,
};
use std::path::{Path, PathBuf};

/// Child files belong to an output. A replacement writer sees the same files.
pub fn child_path(root: &Path, output: OutputId, index: usize) -> PathBuf {
    root.join(format!("output-{}", output.get()))
        .join(format!("child-{index}"))
}

/// Keep every scope component on the wire, including generation and session.
pub fn key(attempt: CreateAttempt) -> String {
    let execution = attempt.execution;
    format!(
        "{}:{}:{}:{}:{}:{}",
        execution.task.get(),
        execution.id.get(),
        execution.generation.get(),
        execution.session.instance.get(),
        execution.session.epoch.get(),
        attempt.number.get(),
    )
}

/// A single request can be forwarded verbatim while withholding the reply.
pub fn create(attempt: CreateAttempt, download: Download) -> String {
    format!(
        "create {} {} {}",
        key(attempt),
        download.source.get(),
        download.output.get(),
    )
}

/// Recover the independent writer's call identity even when it is absent
/// from the restored database.
pub fn decode_attempt(key: &str) -> Option<CreateAttempt> {
    let [task, id, generation, instance, epoch, number]: [&str; 6] =
        key.split(':').collect::<Vec<_>>().try_into().ok()?;
    let execution = Execution {
        task: TaskId::new(task.parse().ok()?)?,
        id: ExecutionId::new(id.parse().ok()?)?,
        generation: Generation::new(generation.parse().ok()?)?,
        session: Session {
            instance: InstanceId::new(instance.parse().ok()?)?,
            epoch: InstanceEpoch::new(epoch.parse().ok()?)?,
        },
    };
    Some(CreateAttempt {
        execution,
        number: Attempt::new(number.parse().ok()?)?,
    })
}

//! Snapshot reads, replay and statuses must agree on range boundaries even
//! when tasks become visible out of allocation order.

use ito_domain::TaskId;

/// A filter may only narrow the authenticated principal's own tasks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    /// Every visible task, including removal tombstones.
    All,
    /// A single task, if visible.
    Task(TaskId),
    /// An independent view over a fixed interval, including future IDs.
    Range(TaskRange),
}

impl Filter {
    /// Check filter membership after verifying ownership.
    pub fn includes(self, task: TaskId) -> bool {
        match self {
            Self::All => true,
            Self::Task(selected) => selected == task,
            Self::Range(range) => {
                range.start.get() <= task.get()
                    && range.end.is_none_or(|next| task.get() < next.get())
            }
        }
    }
}

/// A nonempty half-open interval of task IDs. The interval can contain no
/// visible rows today but still receive changes during replay.
///
/// ```
/// use ito_ports::watch::TaskRange;
/// fn tail(range: TaskRange) -> bool { range.end().is_none() }
/// ```
///
/// ```compile_fail
/// use ito_ports::watch::TaskRange;
/// fn tail(mut range: TaskRange) -> bool {
///     range.end = Some(range.start());
///     range.end().is_none()
/// }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaskRange {
    start: TaskId,
    end: Option<TaskId>,
}

impl TaskRange {
    /// Missing bounds denote the beginning and unbounded end of the ID
    /// space. Reject empty or reversed intervals instead of repeating a partition.
    pub fn new(start: Option<TaskId>, end: Option<TaskId>) -> Option<Self> {
        let start = start.or_else(|| TaskId::new(1))?;
        if end.is_some_and(|next| next.get() <= start.get()) {
            return None;
        }
        Some(Self { start, end })
    }

    /// First included ID, regardless of whether it has been allocated.
    pub fn start(self) -> TaskId {
        self.start
    }

    /// First excluded ID. When discovering partitions, continue here or
    /// stop on `None` to retain a final view covering all future allocations.
    pub fn end(self) -> Option<TaskId> {
        self.end
    }
}

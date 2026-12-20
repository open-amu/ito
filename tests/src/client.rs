//! Keep authorization and the request window fixed so retries exercise the original scope.

use ito_domain::{ControlVersion, Download, OutputId, RequestId, SourceId, TaskId};
use ito_ports::acceptance::{Command, Create, Pause, Remove, Request, Resume, Scope, WindowId};

/// A caller holding an issued authorization and a single immutable request window.
#[derive(Clone, Copy)]
pub struct Client {
    /// Current authorization used to query tasks and receipts.
    pub scope: Scope,
    /// Window originally issued for these requests.
    pub window: WindowId,
}

impl Client {
    /// Construct a request using only synthetic source and output identities.
    pub fn create(self, request: u64, source: u64, output: u64) -> Request {
        Request {
            scope: self.scope,
            window: self.window,
            command: Command::Create(Create {
                request: RequestId::new(request).expect("nonzero create request"),
                download: Download {
                    source: SourceId::new(source).expect("nonzero source"),
                    output: OutputId::new(output).expect("nonzero output"),
                },
            }),
        }
    }

    /// A pause changes intent without abandoning the current execution.
    pub fn pause(self, request: u64, task: TaskId, expected: ControlVersion) -> Request {
        Request {
            scope: self.scope,
            window: self.window,
            command: Command::Pause(Pause {
                request: RequestId::new(request).expect("nonzero pause request"),
                task,
                expected,
            }),
        }
    }

    /// A resume supersedes the previous pause intent.
    pub fn resume(self, request: u64, task: TaskId, expected: ControlVersion) -> Request {
        Request {
            scope: self.scope,
            window: self.window,
            command: Command::Resume(Resume {
                request: RequestId::new(request).expect("nonzero resume request"),
                task,
                expected,
            }),
        }
    }

    /// Removal has a separate request key and a user-visible version to check.
    pub fn remove(self, request: u64, task: TaskId, expected: ControlVersion) -> Request {
        Request {
            scope: self.scope,
            window: self.window,
            command: Command::Remove(Remove {
                request: RequestId::new(request).expect("nonzero remove request"),
                task,
                expected,
            }),
        }
    }
}

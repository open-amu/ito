use ito_domain::{ControlVersion, Download, OutputId, RequestId, SourceId, TaskId};
use ito_ports::service::{Command, Create, Remove, Request, Scope, WindowId};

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

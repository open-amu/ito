//! One command keeps its internal window through a short refusal.
//! A later edit cannot borrow that command's receipt.

use super::ProfileClient;
use crate::ProfileError;
use ito_ports::acceptance::{Command, Request, WindowId};

// Each managed call can reach several confirmed refusals. A newly
// observed version is a different command and gets a different window.
#[derive(Default)]
pub(crate) struct Submission(Option<Request>);

impl Submission {
    pub(crate) fn request(
        &mut self,
        client: &ProfileClient,
        command: impl Fn(ito_domain::RequestId) -> Command,
    ) -> Result<Request, ProfileError> {
        if let Some(previous) = &self.0
            && command(previous.command.id()) == previous.command
        {
            return Ok(previous.clone());
        }
        let window = client
            .shared
            .store
            .issue_window(client.scope, WindowId::LOCAL_TTL)?;
        let request = Request {
            scope: client.scope,
            window,
            command: command(window.request_id()?),
        };
        self.0 = Some(request.clone());
        Ok(request)
    }
}

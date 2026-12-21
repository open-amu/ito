//! A partial or malformed response must never lift the restore barrier.

use ito_contracts::fake;
use ito_domain::{Binding, BindingId, OutputId};
use ito_ports::{
    recovery::{LiveWriter, ProfileInventory, RecoverySurvey},
    session::DriverSession,
    store::History,
};

use super::Writer;

impl RecoverySurvey for Writer {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        let reply = self.request("survey");
        let mut fields = reply.split_ascii_whitespace();
        if fields.next()? != "live" {
            return None;
        }
        let count = fields.next()?.parse::<usize>().ok()?;
        let mut writers = Vec::new();
        for _ in 0..count {
            let attempt = fake::decode_attempt(fields.next()?)?;
            if attempt.execution.session != self.session() {
                return None;
            }
            writers.push(LiveWriter {
                binding: Binding {
                    attempt,
                    id: BindingId::new(fields.next()?.parse().ok()?)?,
                },
                output: OutputId::new(fields.next()?.parse().ok()?)?,
                paused: fields.next()?.parse().ok()?,
                payloads: ito_ports::recovery::PayloadCustody::Detached,
            });
        }
        if fields.next().is_some() {
            return None;
        }
        Some(ProfileInventory {
            history,
            sessions: vec![self.session()],
            writers,
        })
    }
}

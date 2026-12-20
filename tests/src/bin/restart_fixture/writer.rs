//! The process owns an independent ledger of all calls, including unresolved
//! attempts and writers absent from the engine's most recent backup.

use std::{collections::BTreeMap, io, path::Path};

use ito_domain::OutputId;

use super::{output::Group, send};

enum Call {
    Rejected,
    Pending,
    NotApplied,
    Bound(Group),
}

#[derive(Default)]
enum NextCall {
    #[default]
    Write,
    Reject,
    Interrupt,
}

type Ledger = BTreeMap<String, Call>;

pub(super) fn run(root: &Path) {
    let mut calls = Ledger::new();
    let mut next = NextCall::default();
    // Each binding and its two children have distinct lifetime IDs, even
    // after a retired group's files are acquired again by another writer.
    let mut next_binding = 90;
    for line in io::stdin().lines() {
        let request = line.expect("writer command");
        let parts = request.split_ascii_whitespace().collect::<Vec<_>>();
        let response = match parts.as_slice() {
            ["reject"] => {
                next = NextCall::Reject;
                "ok".into()
            }
            ["interrupt"] => {
                next = NextCall::Interrupt;
                "ok".into()
            }
            ["count"] => calls.len().to_string(),
            ["create", key, _source, output] => {
                assert!(!calls.contains_key(*key), "duplicate call");
                let call = match std::mem::take(&mut next) {
                    NextCall::Reject => Call::Rejected,
                    NextCall::Interrupt => Call::Pending,
                    NextCall::Write => {
                        let output =
                            OutputId::new(output.parse().expect("output")).expect("nonzero output");
                        let group = Group::start(root, output, next_binding);
                        next_binding += 3;
                        Call::Bound(group)
                    }
                };
                calls.insert(key.to_string(), call);
                evidence(calls.get(*key))
            }
            ["inventory", key] => match calls.get(*key) {
                Some(Call::Pending) => "in_flight".into(),
                call => evidence(call),
            },
            ["terminate", key] => {
                let pending = calls.get_mut(*key).expect("interrupted call");
                assert!(matches!(pending, Call::Pending));
                *pending = Call::NotApplied;
                "ok".into()
            }
            ["survey"] => survey(&calls),
            [operation @ ("control" | "inspect"), key, binding, kind, id] => {
                match calls.get_mut(*key) {
                    Some(Call::Bound(group)) if binding.parse::<u64>() == Ok(group.binding) => {
                        if *operation == "control" {
                            group.control(kind, id);
                        }
                        group.inspect(kind, id)
                    }
                    _ => "unknown".into(),
                }
            }
            ["advance", key, index] => {
                group(&mut calls, key).advance(index.parse().expect("child index"));
                "ok".into()
            }
            ["append", key] => group(&mut calls, key).append().into(),
            ["retire", key] => {
                // Independent intervention after restoring a backup with a missing call.
                group(&mut calls, key).retire();
                "ok".into()
            }
            _ => panic!("unexpected command {request}"),
        };
        send(&response);
    }
}

fn evidence(call: Option<&Call>) -> String {
    match call {
        Some(Call::Bound(group)) => format!("bound {}", group.binding),
        Some(Call::Rejected) => "rejected 7".into(),
        Some(Call::NotApplied) => "not_applied".into(),
        Some(Call::Pending) | None => "unknown".into(),
    }
}

fn group<'a>(calls: &'a mut Ledger, key: &str) -> &'a mut Group {
    let Some(Call::Bound(group)) = calls.get_mut(key) else {
        panic!("wrong binding lifetime");
    };
    group
}

fn survey(calls: &Ledger) -> String {
    let mut records = Vec::new();
    for (key, call) in calls {
        match call {
            Call::Pending => return "pending".into(),
            Call::Bound(group) if group.active() => {
                records.push(format!(
                    "{key} {} {} {}",
                    group.binding,
                    group.output.get(),
                    group.paused
                ));
            }
            _ => {}
        }
    }
    format!("live {} {}", records.len(), records.join(" "))
}

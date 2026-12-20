//! Independent driver with one managed output, two writers and a durable-in-process
//! call ledger. A negative lookup cannot complete an interrupted call.

use std::{collections::HashMap, io, path::Path};

use super::{output::Group, send};

enum Call {
    Rejected,
    Pending,
    NotApplied,
    Bound(Group),
}

pub(super) fn run(root: &Path) {
    let mut calls = HashMap::<String, Call>::new();
    let mut mode = "write";
    let mut count = 0;
    for line in io::stdin().lines() {
        let request = line.expect("writer command");
        let parts = request.split_ascii_whitespace().collect::<Vec<_>>();
        let response = match parts.as_slice() {
            ["reject"] => {
                mode = "reject";
                "ok"
            }
            ["interrupt"] => {
                mode = "interrupt";
                "ok"
            }
            ["count"] => {
                send(&count.to_string());
                continue;
            }
            ["create", key, _source, output] => {
                count += 1;
                let call = match std::mem::replace(&mut mode, "write") {
                    "reject" => Call::Rejected,
                    "interrupt" => Call::Pending,
                    _ => Call::Bound(Group::start(root, output)),
                };
                assert!(
                    calls.insert(key.to_string(), call).is_none(),
                    "duplicate call"
                );
                inventory(calls.get(*key))
            }
            ["inventory", key] => inventory(calls.get(*key)),
            ["terminate", key] => {
                let pending = calls.get_mut(*key).expect("interrupted call");
                assert!(matches!(pending, Call::Pending));
                *pending = Call::NotApplied;
                "ok"
            }
            ["survey"] => {
                send(&survey(&calls));
                continue;
            }
            [operation, key, "90", id] if matches!(*operation, "stop" | "inspect") => {
                let group = group(&mut calls, key);
                if *operation == "stop" {
                    group.stop(id);
                }
                send(&group.inspect(id));
                continue;
            }
            ["advance", key, index] => {
                group(&mut calls, key).advance(index.parse().expect("child index"));
                "ok"
            }
            ["append", key] => {
                group(&mut calls, key).append();
                "ok"
            }
            ["retire", key] => {
                // Independent intervention after restoring a backup with a missing call.
                group(&mut calls, key).retire();
                "ok"
            }
            _ => panic!("unexpected command {request}"),
        };
        send(response);
    }
}

fn inventory(call: Option<&Call>) -> &'static str {
    match call {
        Some(Call::Bound(_)) => "bound 90",
        Some(Call::Rejected) => "rejected 7",
        Some(Call::NotApplied) => "not_applied",
        Some(Call::Pending) | None => "unknown",
    }
}

fn group<'a>(calls: &'a mut HashMap<String, Call>, key: &str) -> &'a mut Group {
    let Some(Call::Bound(group)) = calls.get_mut(key) else {
        panic!("wrong binding lifetime");
    };
    group
}

fn survey(calls: &HashMap<String, Call>) -> String {
    if calls.values().any(|call| matches!(call, Call::Pending)) {
        return "pending".into();
    }
    for (key, call) in calls {
        if let Call::Bound(group) = call
            && group.active()
        {
            return format!("live {key} 90 {}", group.output);
        }
    }
    "empty".into()
}

//! This sibling has no database connection. Losing the engine cannot end
//! the writer's lifetime or supply a second authorization.

use ito_contracts::managed;
use ito_fs::WriteHandle;
use ito_ports::store::ProfileId;
use std::{io, path::Path};

use super::send;

pub(super) fn run(path: &Path) {
    let mut lines = io::stdin().lines();
    let first = lines.next().expect("create command").expect("handoff");
    let mut parts = first.splitn(5, ' ');
    assert_eq!(parts.next(), Some("create"));
    let key = parts.next().expect("correlation");
    assert_eq!(parts.next(), Some("20"));
    assert_eq!(parts.next(), Some("30"));
    let manifest = managed::decode(parts.next().expect("authorized group"));
    let profile = ProfileId::new(41).expect("fixture profile");
    let mut writer = WriteHandle::attach(path, profile, &manifest).expect("attach");
    for index in 0..2 {
        writer.write_all(index, b"first\n").expect("started");
    }
    send("bound 90");
    for line in lines {
        let line = line.expect("command");
        let (command, attempt) = line.split_once(' ').expect("key");
        assert_eq!(attempt, key);
        match command {
            "inventory" => send("bound 90"),
            "append" => {
                for index in 0..2 {
                    writer
                        .write_all(index, b"survived\n")
                        .expect("still writing");
                }
                send("ok");
            }
            "stop" => {
                writer.close().expect("flush and close");
                send("drained");
                return;
            }
            _ => panic!("unexpected command or duplicate create"),
        }
    }
}

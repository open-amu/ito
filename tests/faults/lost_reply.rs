//! T02. Exit the service process after SQLite commits, before returning a response.

use std::{env, path::Path, process};

use ito_contracts::{Client, Database, Host, Totals};
use ito_ports::acceptance::{Authorization, EngineService, PrincipalId, Scope, WindowId};

const FILE: &str = "ITO_TEST_LOST_REPLY_DB";
const GRANT: &str = "ITO_TEST_LOST_REPLY_GRANT";
const WINDOW: &str = "ITO_TEST_LOST_REPLY_WINDOW";
const OWNER: u64 = 1;

fn commit_and_exit(path: &Path) -> ! {
    let host = Host::attach(path);
    let grant = env::var(GRANT)
        .expect("grant")
        .parse()
        .expect("grant version");
    let scope = Scope {
        profile: host.history.profile,
        epoch: host.history.epoch,
        principal: PrincipalId::new(OWNER).expect("owner"),
        authorization: Authorization::new(grant).expect("grant"),
    };
    let window = WindowId {
        history: host.history,
        serial: env::var(WINDOW)
            .expect("window")
            .parse()
            .expect("window number"),
    };
    let client = Client { scope, window };
    host.service
        .submit(client.create(10, 20, 30))
        .expect("commit in child");
    // Keep both SQLite connections alive. No Rust destructor gets to drain the host.
    process::exit(0)
}

#[test]
fn lost_reply_survives_process_exit() {
    if let Some(path) = env::var_os(FILE) {
        commit_and_exit(Path::new(&path));
    }

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(OWNER);
    let original = client.create(10, 20, 30);
    host.close();

    let child = process::Command::new(env::current_exe().expect("current test executable"))
        .args(["--exact", "lost_reply_survives_process_exit", "--nocapture"])
        .env(FILE, db.path())
        .env(GRANT, client.scope.authorization.get().to_string())
        .env(WINDOW, client.window.serial.to_string())
        .output()
        .expect("run service process");
    assert!(child.status.success(), "child failed: {child:?}");

    let host = db.reopen();
    // Check durability before the retry gets any opportunity to create missing rows.
    let recovered = host
        .service
        .receipt(client.scope, original.command.id())
        .expect("use the original authorization")
        .expect("committed before process exit");
    assert_eq!(recovered.window, client.window);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(host.service.submit(original), Ok(recovered));
    assert_eq!(db.totals(), Totals::created(1));
}

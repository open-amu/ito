//! A real task without a coordinator lets each test control the next
//! admission, registration and worker failure.

use crate::{ProfileClient, Receipt, Shared};
use std::{sync::Arc, time::Duration};

pub(crate) fn unscheduled() -> (tempfile::TempDir, ProfileClient, Receipt) {
    use crate::{Metainfo, PrincipalId, ProfileOptions, announce::Announcers};
    use ito_fs::{Root, create_private_directory};
    use ito_runtime::SystemClock;
    use ito_sqlite::ProcessLock;

    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("database");
    create_private_directory(&root).expect("output");
    let database = db.join("tasks.db");
    let (store, lock) = ProcessLock::create(&database, SystemClock).expect("store");
    let scope = store
        .authorize(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    let output = Root::register(&root, store.history().profile).expect("register");
    let shared = Arc::new(Shared::new(
        store,
        lock,
        output,
        ProfileOptions::new(database, root),
        ito_tracker::Client::new(Duration::from_secs(1)).expect("tracker"),
        Announcers::new().expect("announcers"),
    ));
    let client = ProfileClient { shared, scope };
    let input =
        b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    let (info, sources) = Metainfo::extract(input).expect("metainfo");
    let row = client
        .create(client.request().expect("key"), &info, &sources)
        .expect("create");
    (temp, client, row)
}

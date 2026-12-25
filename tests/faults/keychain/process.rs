//! Only children use Security.framework. Each owns the same private test
//! keychain for a single stage. The pipe transports no source or key bytes.

use super::*;
use ito_ports::acceptance::{Authorization, PrincipalId, Scope, WindowId};
use security_framework::os::macos::keychain::SecKeychain;
use std::{
    env,
    fs::Permissions,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const ROLE: &str = "ITO_VAULT_CASE";
const PREFIX: &str = "ito-rotation-test-";
const TEST: &str =
    "keychain::a_killed_rotation_preserves_the_initial_receipt_and_both_source_batches";
const READY: &str = "vault-cut";

pub(super) fn directory() -> TempDir {
    tempfile::Builder::new()
        .prefix(PREFIX)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/private/tmp")
        .expect("private directory")
}

pub(super) fn worker() -> bool {
    let Ok(role) = env::var(ROLE) else {
        return false;
    };
    let dir = env::current_dir().expect("isolated directory");
    assert_eq!(dir.parent(), Some(Path::new("/private/tmp")));
    assert!(
        dir.file_name()
            .expect("fixture")
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
    );
    assert_eq!(
        dir.metadata().expect("private").permissions().mode() & 0o777,
        0o700
    );
    let path = |name| {
        let path = std::path::PathBuf::from(env::var_os(name).expect("fixture path"));
        assert_eq!(path.canonicalize().expect("local"), path);
        assert!(path.starts_with(&dir));
        path
    };
    let _silent = SecKeychain::disable_user_interaction().expect("disable interaction");
    let host = Host::attach(&path("ITO_VAULT_DB"));
    let client = Client {
        scope: Scope {
            profile: host.history.profile,
            epoch: host.history.epoch,
            principal: PrincipalId::new(1).expect("owner"),
            authorization: Authorization::new(
                env::var("ITO_VAULT_GRANT")
                    .expect("authorization")
                    .parse()
                    .expect("counter"),
            )
            .expect("grant"),
        },
        window: WindowId {
            history: host.history,
            serial: env::var("ITO_VAULT_WINDOW")
                .expect("window")
                .parse()
                .expect("counter"),
        },
    };
    let root = Root::register(&path("ITO_VAULT_FILES"), host.history.profile).expect("same root");
    let chain = rotation::open(&dir, role == "create");
    admission::apply(&host, client, &root, &chain, &role);
    if role != "replay" {
        cut();
    }
    root.close();
    host.close();
    signal();
    true
}

fn signal() {
    println!("\n{READY}");
    io::stdout().flush().expect("signal supervisor");
}

pub(super) fn cut() -> ! {
    signal();
    io::stdin().read_exact(&mut [0]).expect("hold the barrier");
    panic!("the host must be killed");
}

pub(super) fn run(dir: &TempDir, db: &Database, files: &TempDir, client: Client, role: &str) {
    let mut child = Command::new(env::current_exe().expect("same signed image"))
        .current_dir(dir.path())
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, role)
        .env("ITO_VAULT_DB", db.path())
        .env("ITO_VAULT_FILES", files.path())
        .env(
            "ITO_VAULT_GRANT",
            client.scope.authorization.get().to_string(),
        )
        .env("ITO_VAULT_WINDOW", client.window.serial.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("private keychain host");
    let stdout = child.stdout.take().expect("output");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut output = BufReader::new(stdout);
        for line in output.by_ref().lines().map_while(Result::ok) {
            if line == READY {
                let _ = send.send(());
                break;
            }
        }
        let _ = io::copy(&mut output, &mut io::sink());
    });
    let barrier = receive.recv_timeout(Duration::from_secs(60));
    if barrier.is_err() {
        ito_contracts::crash::reap(&mut child);
    } else if role == "replay" {
        assert!(child.wait().expect("last host").success());
    } else {
        ito_contracts::crash::kill_at_barrier(&mut child);
    }
    reader.join().expect("observer");
    assert!(barrier.is_ok(), "did not reach {role}");
}

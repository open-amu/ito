//! Each child opens the same private test key store for a single stage.
//! The pipe transports no source or key bytes.

use super::*;
use ito_ports::acceptance::{Authorization, PrincipalId, Scope, WindowId};
#[cfg(target_os = "macos")]
use security_framework::os::macos::keychain::SecKeychain;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};
#[cfg(target_os = "macos")]
use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::Path};
use tempfile::TempDir;

const ROLE: &str = "ITO_VAULT_CASE";
const PREFIX: &str = "ito-rotation-test-";
const TEST: &str =
    "keychain::a_killed_rotation_preserves_the_initial_receipt_and_both_source_batches";
const READY: &str = "vault-cut";

#[cfg(target_os = "macos")]
pub(super) fn directory() -> TempDir {
    tempfile::Builder::new()
        .prefix(PREFIX)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/private/tmp")
        .expect("private directory")
}

#[cfg(windows)]
pub(super) fn directory() -> TempDir {
    tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir()
        .expect("isolated workspace")
}

pub(super) fn worker() -> bool {
    let Ok(role) = env::var(ROLE) else {
        return false;
    };
    let dir = env::current_dir().expect("isolated directory");
    #[cfg(target_os = "macos")]
    assert_eq!(dir.parent(), Some(Path::new("/private/tmp")));
    assert!(
        dir.file_name()
            .expect("fixture")
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        dir.metadata().expect("private").permissions().mode() & 0o777,
        0o700
    );
    // Windows canonical paths have a verbatim prefix. Compare the physical
    // locations without changing the ordinary spelling passed to the host.
    #[cfg(windows)]
    let base = dir.canonicalize().expect("physical workspace");
    #[cfg(windows)]
    assert_eq!(
        base.parent(),
        Some(env::temp_dir().canonicalize().expect("temp").as_path())
    );
    #[cfg(target_os = "macos")]
    let base = &dir;
    let path = |name| {
        let path = std::path::PathBuf::from(env::var_os(name).expect("fixture path"));
        let relative = path.strip_prefix(&dir).expect("inside the workspace");
        assert_eq!(path.canonicalize().expect("local"), base.join(relative));
        path
    };
    #[cfg(target_os = "macos")]
    let _silent = SecKeychain::disable_user_interaction().expect("disable interaction");
    let after_kill = matches!(role.as_str(), "before" | "inserted" | "verify" | "replay");
    let db = path("ITO_VAULT_DB");
    let host = if after_kill {
        Host::attach_after_kill(&db)
    } else {
        Host::attach(&db)
    };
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
    let files = path("ITO_VAULT_FILES");
    let root = if after_kill {
        crash::register_after_kill(&files, host.history.profile)
    } else {
        Root::register(&files, host.history.profile).expect("same root")
    };
    #[cfg(target_os = "macos")]
    let chain = rotation::open(&dir, role == "create");
    #[cfg(windows)]
    let (_pin, chain) = rotation::open(&dir, role == "create");
    admission::apply(&host, client, &root, &chain, &role);
    if role != "replay" {
        cut();
    }
    root.close();
    host.close();
    signal();
    #[cfg(windows)]
    {
        println!("{}", crash::NORMAL_EXIT);
        io::stdout().flush().expect("normal exit");
    }
    true
}

fn signal() {
    println!("\n{READY}");
    io::stdout().flush().expect("signal supervisor");
}

pub(super) fn cut() -> ! {
    signal();
    crash::hold_until_killed()
}

pub(super) fn run(dir: &TempDir, db: &Database, files: &ManagedDir, client: Client, role: &str) {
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
    let replay = role == "replay";
    let reader = thread::spawn(move || {
        let mut output = BufReader::new(stdout);
        for line in output.by_ref().lines().map_while(Result::ok) {
            if line == READY {
                let _ = send.send(());
                break;
            }
        }
        #[cfg(windows)]
        if replay {
            let mut normal = false;
            for line in output.lines() {
                normal |= line.expect("exit frame") == crash::NORMAL_EXIT;
            }
            assert!(normal, "missing replay exit frame");
        } else {
            crash::reject_normal_exit(output.lines());
        }
        #[cfg(target_os = "macos")]
        let _ = io::copy(&mut output, &mut io::sink());
    });
    let barrier = receive.recv_timeout(Duration::from_secs(60));
    if barrier.is_err() {
        crash::reap(&mut child);
    } else if replay {
        assert!(child.wait().expect("last host").success());
    } else {
        crash::kill_at_barrier(&mut child);
    }
    reader.join().expect("observer");
    assert!(barrier.is_ok(), "did not reach {role}");
}

//! Run Security.framework only in isolated children. Keep the input pipe
//! open through SIGKILL so the writer cannot unwind or report a clean exit.

use ito_ports::sources::MAX_CIPHERTEXT_BYTES;
use security_framework::os::macos::keychain::SecKeychain;
use std::{
    env,
    fs::Permissions,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const ROLE: &str = "ITO_TEST_PRIVATE_KEYCHAIN";
const PREFIX: &str = "ito-keychain-fixture-";
const READY: &str = "ito-keychain-ready";
const MAX_FRAME: usize = 32 + MAX_CIPHERTEXT_BYTES;

fn child(dir: &Path, role: &str) -> Child {
    Command::new(env::current_exe().expect("same signed test image"))
        .current_dir(dir)
        .env(ROLE, role)
        .args([
            "--exact",
            "macos::tests::independent_keychains_retain_source_authority_across_owner_death",
            "--nocapture",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("launch keychain fixture")
}

fn receive(stream: impl Read) -> Option<Vec<u8>> {
    let mut reader = BufReader::new(stream);
    // libtest writes a preamble to the same pipe.
    for line in reader.by_ref().lines() {
        if line.ok()? == READY {
            let mut size = [0; 2];
            reader.read_exact(&mut size).ok()?;
            let length = usize::from(u16::from_be_bytes(size));
            if length > MAX_FRAME {
                return None;
            }
            let mut frame = vec![0; length];
            reader.read_exact(&mut frame).ok()?;
            return Some(frame);
        }
    }
    None
}

fn send(frame: &[u8]) {
    let mut out = io::stdout().lock();
    writeln!(out, "\n{READY}").expect("ready");
    let size = u16::try_from(frame.len()).expect("bounded frame");
    out.write_all(&size.to_be_bytes()).expect("frame length");
    out.write_all(frame).expect("frame");
    out.flush().expect("release parent");
}

fn run(dir: &Path, role: &str, input: &[u8]) -> Vec<u8> {
    let mut process = child(dir, role);
    let mut hold = process.stdin.take().expect("input");
    let mut reader = process.stdout.take().expect("output");
    let (send, wait) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        let _ = send.send(receive(&mut reader));
        // Drain the harness summary until the verifier exits.
        let _ = io::copy(&mut reader, &mut io::sink());
    });
    if role == "verify" {
        hold.write_all(input).expect("pass on sealed bytes");
        drop(hold);
    }
    let frame = wait.recv_timeout(Duration::from_secs(30)).ok().flatten();
    if role == "write" || frame.is_none() {
        let _ = process.kill();
    }
    let status = process.wait().expect("reap child");
    worker.join().expect("reader");
    let frame = frame.expect("child reached its pipe barrier");
    if role == "write" {
        assert_eq!(status.signal(), Some(9), "writer must die by SIGKILL");
    } else {
        assert!(status.success());
    }
    frame
}

pub(super) fn check(provision: fn(&Path) -> Vec<u8>, verify: fn(&Path, &[u8])) {
    let Ok(role) = env::var(ROLE) else {
        // Avoid TMPDIR, login keychain names and user search paths.
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/private/tmp")
            .expect("private directory");
        let frame = run(dir.path(), "write", &[]);
        assert!(frame.len() > 32);
        assert!(run(dir.path(), "verify", &frame).is_empty());
        dir.close().expect("remove synthetic keychains");
        return;
    };
    let dir = env::current_dir().expect("private directory");
    assert_eq!(dir.parent(), Some(Path::new("/private/tmp")));
    assert!(
        dir.file_name()
            .expect("fixture")
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
    );
    let _silent = SecKeychain::disable_user_interaction().expect("no keychain dialogs");
    match role.as_str() {
        "write" => {
            send(&provision(&dir));
            let _ = io::stdin().read_exact(&mut [0]);
            panic!("expected termination at the barrier")
        }
        "verify" => {
            let mut bytes = Vec::new();
            io::stdin()
                .take(MAX_FRAME as u64 + 1)
                .read_to_end(&mut bytes)
                .expect("sealed bytes");
            assert!(bytes.len() <= MAX_FRAME);
            verify(&dir, &bytes);
            send(&[]);
        }
        _ => panic!("unknown fixture role"),
    }
}

"""Kill a bound writer in one PID namespace and recover in another on the same disk."""

import argparse
from contextlib import ExitStack, contextmanager
import os
from pathlib import Path
import select
import signal
import stat
import subprocess
import tempfile
import time
import uuid


# Both containers wait until their binary has arrived. exec makes the owner
# PID 1 so killing the container kills the writer itself.
START = """
printf '%s %s\\n' "$(cat /proc/sys/kernel/random/boot_id)" "$(stat -Lc %i /proc/self/ns/pid)"
read -r phase
case "$phase" in
    owner) mkdir -m 700 /state/profile ;;
    recover) ;;
    *) exit 2 ;;
esac
exec /probe/ito "$phase" /state/profile
"""


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def command(cli, *args, stdin=subprocess.DEVNULL):
    result = subprocess.run([*cli, *args], check=True, stdin=stdin, stdout=subprocess.PIPE, timeout=60)
    return result.stdout.decode("ascii").strip()


@contextmanager
def storage(cli, bind, run):
    if bind is None:
        name = command(cli, "volume", "create", f"{run}-data")
        try:
            yield ["--mount", f"type=volume,src={name},dst=/state,volume-nocopy"]
        finally:
            command(cli, "volume", "rm", name)
        return
    # CI can supply an empty scratch directory on the filesystem being tested.
    # Mount only the new child and give the probe the caller's UID for cleanup.
    require(bind.is_absolute() and not bind.is_symlink(), "expected an absolute scratch directory")
    bind = bind.resolve(strict=True)
    info = bind.stat()
    require(info.st_uid == os.getuid() and stat.S_IMODE(info.st_mode) == 0o700
            and "," not in str(bind) and not any(bind.iterdir()), "expected empty private scratch")
    with tempfile.TemporaryDirectory(dir=bind) as child:
        yield ["--mount", f"type=bind,src={child},dst=/state", "--user", f"{os.getuid()}:{os.getgid()}"]


def barrier(process):
    # An incomplete marker or a child that never starts cannot stall cleanup.
    deadline = time.monotonic() + 60
    line = bytearray()
    while len(line) < 128:
        timeout = max(0, deadline - time.monotonic())
        require(select.select([process.stdout], [], [], timeout)[0], "container barrier timed out")
        byte = process.stdout.read(1)
        require(byte, "container exited before its barrier")
        if byte == b"\n":
            return line.decode("ascii")
        line.extend(byte)
    raise RuntimeError("invalid container barrier")


@contextmanager
def container(cli, image, mount, probe, name):
    cid = command(cli, "create", "--name", name, "--pull=never", "--interactive", "--network=none", "--read-only",
                  "--cap-drop=ALL", "--security-opt=no-new-privileges", "--pids-limit=64",
                  "--tmpfs=/probe:rw,exec,nosuid,nodev,size=256m,mode=1777", *mount,
                  "--entrypoint=/bin/sh", image, "-ec", START)
    process = None
    try:
        process = subprocess.Popen([*cli, "start", "-ai", cid], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, bufsize=0)
        boot, namespace = barrier(process).split()
        require(uuid.UUID(boot).int and int(namespace) > 0, "missing process identity")
        # No host executable bind. The data mount may also be noexec.
        with probe.open("rb") as binary:
            command(cli, "exec", "-i", cid, "sh", "-ec",
                    "umask 077; cat >/probe/ito; chmod 700 /probe/ito", stdin=binary)
        yield cid, process, boot, namespace
    finally:
        try:
            command(cli, "rm", "--force", "--volumes", cid)
        finally:
            if process is not None:
                if process.poll() is None:
                    process.kill()
                process.communicate(timeout=10)


def check(cli, image, mount, probe, run):
    with container(cli, image, mount, probe, f"{run}-owner") as (owner, writer, boot, old):
        writer.stdin.write(b"owner\n")
        require(barrier(writer) == "BOUND", "missing unsealed writer")
        with container(cli, image, mount, probe, f"{run}-observer") as (observer, _, seen, other):
            require(boot == seen and old != other, "expected a separate observer PID namespace")
            command(cli, "exec", observer, "/probe/ito", "busy", "/state/profile")
            print(f"Same boot, PID namespaces {old} and {other}. Both opens returned Busy.", flush=True)
        command(cli, "kill", "--signal=KILL", owner)
        require(command(cli, "wait", owner) == "137", "owner did not die by SIGKILL")
    # A kernel can immediately recycle the lowest free namespace number.
    # Keep an idle shell holding that number until a distinct shell starts.
    with ExitStack() as candidates:
        for attempt in range(2):
            shell = container(cli, image, mount, probe, f"{run}-successor-{attempt}")
            successor, reader, current, new = candidates.enter_context(shell)
            require(boot == current, "expected the same boot")
            if new != old:
                break
            print(f"Idle shell holds recycled PID namespace number {old}.", flush=True)
        else:
            raise RuntimeError("could not obtain a distinct PID namespace")
        print(f"After SIGKILL, same boot and new PID namespace {new}.", flush=True)
        reader.stdin.write(b"recover\n")
        require(reader.wait(timeout=60) == 0 and command(cli, "wait", successor) == "0",
                "successor failed to recover")
        print("Recovered the unsealed writer and verified the second open.")


def terminate(signum, _frame):
    raise SystemExit(128 + signum)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe", type=Path)
    parser.add_argument("--image", default="debian:bookworm-slim", help="preloaded Linux image")
    parser.add_argument("--bind", type=Path, help="empty private directory on a local CI volume")
    args = parser.parse_args()
    require(args.probe.is_file(), "missing Linux remount_probe")
    # Use the local socket only. An empty config omits registry and proxy credentials.
    host = os.environ.get("DOCKER_HOST") or command(
        ["docker"], "context", "inspect", "--format", "{{.Endpoints.docker.Host}}")
    require(host.startswith("unix:///"), "expected a local Docker daemon")
    run = f"ito-restart-{uuid.uuid4().hex}"
    with tempfile.TemporaryDirectory() as config:
        cli = ["docker", "--config", config, "--host", host]
        with storage(cli, args.bind, run) as mount:
            check(cli, args.image, mount, args.probe, run)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    main()

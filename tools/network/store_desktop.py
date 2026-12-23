"""Cross-process slot retention on private desktop stores only."""

import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time


def await_provision(child, marker):
    """The probe must still be parked when we observe its complete receipt."""
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            data = marker.read_bytes()
        except FileNotFoundError:
            data = b""
        if child.poll() is not None:
            raise RuntimeError("provisioner exited before forced termination")
        if data == b"1":
            return
        if data:
            raise RuntimeError("invalid provisioning receipt")
        # Creation and writing the byte are separate filesystem operations.
        time.sleep(0.05)
    raise RuntimeError("isolated vault did not acknowledge provisioning")


def exercise(binary, root, env):
    env["ITO_TEST_PROFILE"] = str(secrets.randbits(62) + 2)
    env["ITO_ISOLATED_STORE_TEST"] = "provision"
    with subprocess.Popen([binary], cwd=root, env=env) as child:
        try:
            await_provision(child, root / "ready")
        finally:
            child.kill()
        if child.wait(timeout=10) == 0:
            raise RuntimeError("provisioner terminated normally")
    env["ITO_ISOLATED_STORE_TEST"] = "verify"
    subprocess.run([binary], cwd=root, check=True, timeout=45, env=env)
    if (root / "verified").read_bytes() != b"1":
        raise RuntimeError("retained key did not verify the original envelope")


def linux(binary, root):
    # Neither gnome-keyring nor the probe inherits the user's home, session
    # bus, keyring address or XDG directories. No daemon is left running.
    env = {"HOME": str(root), "PATH": os.defpath, "XDG_RUNTIME_DIR": str(root),
           "XDG_DATA_HOME": str(root / "data"), "XDG_CONFIG_HOME": str(root / "config")}
    subprocess.run(["dbus-run-session", "--", sys.executable, "-B", str(Path(__file__).resolve()),
                    "--private-bus", str(binary)], cwd=root, env=env, check=True, timeout=130)


def on_private_bus(binary):
    root = Path.cwd()
    if not (str(root) == os.environ["HOME"] == os.environ["XDG_RUNTIME_DIR"]
            and root.name.startswith("ito-store-") and "DBUS_SESSION_BUS_ADDRESS" in os.environ):
        raise RuntimeError("a disposable desktop session is required")
    args = ["gnome-keyring-daemon", "--foreground", "--unlock", "--components=secrets"]
    with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL) as daemon:
        try:
            daemon.stdin.write(b"synthetic-test-only")
            daemon.stdin.close()
            subprocess.run(["gdbus", "wait", "--session", "--timeout", "15",
                            "org.freedesktop.secrets"], timeout=20, check=True)
            if daemon.poll() is not None:
                raise RuntimeError("private daemon unavailable")
            exercise(binary, root, os.environ.copy())
        finally:
            daemon.kill()


def check(binary):
    with tempfile.TemporaryDirectory(prefix="ito-store-") as directory:
        if sys.platform == "linux":
            linux(binary, Path(directory))
        elif sys.platform == "win32":
            exercise(binary, Path(directory), os.environ.copy())
        else:
            raise RuntimeError("no desktop fixture on this platform")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] != "--private-bus":
        raise SystemExit("use platforms.py --exercise")
    on_private_bus(Path(sys.argv[2]))

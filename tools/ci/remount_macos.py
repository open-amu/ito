"""Force out only disposable images. The live owner remains stopped until its kill."""

from contextlib import contextmanager, nullcontext
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def image(*args):
    subprocess.run(["/usr/bin/hdiutil", *args], check=True, timeout=60, stdout=subprocess.DEVNULL)


@contextmanager
def mounted(image_path):
    mount = image_path.with_suffix("")
    mount.mkdir(exist_ok=True)
    require(not mount.is_mount(), "mount point already in use")
    try:
        image("attach", "-quiet", "-nobrowse", "-owners", "on", "-mountpoint", mount, image_path)
        require(mount.is_mount(), "expected a private mount")
        mount.chmod(0o700)
        yield mount
    finally:
        if mount.is_mount():
            image("detach", "-quiet", "-force", mount)
        require(not mount.is_mount(), "test image still attached")
        mount.rmdir()


def terminate(owner):
    require(owner.poll() is None, "owner exited before the kill")
    owner.kill()
    require(owner.wait(timeout=30) == -signal.SIGKILL, "expected SIGKILL")


def check(probe, work, filesystem, live, shift):
    original = work / "profile.dmg"
    blocker = work / "occupied.dmg"
    for path in ((original, blocker) if shift else (original,)):
        image("create", "-size", "64m", "-fs", filesystem, "-volname", path.stem, path)
    owner = None
    try:
        with mounted(original) as volume:
            home = volume / "private"
            home.mkdir(mode=0o700)
            owner = subprocess.Popen([probe, "owner", home], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            require(select.select([owner.stdout], [], [], 30)[0], "missing owner barrier")
            require(owner.stdout.readline() == b"BOUND\n", "owner failed before binding")
            record = home / "tasks.db.ito-life"
            before = record.stat()
            saved = record.read_bytes()
            if live:
                owner.send_signal(signal.SIGSTOP)
                _, status = os.waitpid(owner.pid, os.WUNTRACED)
                require(os.WIFSTOPPED(status), "owner was not stopped")
            else:
                terminate(owner)
        # Occupy the freed device number before reattaching the same image.
        with mounted(blocker) if shift else nullcontext(), mounted(original):
            after = record.stat()
            print(f"{filesystem} owner={'alive' if live else 'killed'} "
                  f"st_dev={before.st_dev}->{after.st_dev}", flush=True)
            if shift:
                require(before.st_dev != after.st_dev, "device number reused")
            require(before.st_ino == after.st_ino and saved == record.read_bytes(), "record changed")
            if live:
                subprocess.run([probe, "busy", home], check=True, timeout=30)
                require(record.read_bytes() == saved, "living owner's evidence overwritten")
                terminate(owner)
            subprocess.run([probe, "recover", home], check=True, timeout=30)
    finally:
        if owner is not None:
            if owner.poll() is None:
                terminate(owner)
            owner.stdin.close()
            owner.stdout.close()


def main(probe):
    require(sys.platform == "darwin", "macOS only")
    failures = []
    for filesystem in ("APFS", "JHFS+"):
        for live, shift in ((False, True), (True, False), (True, True)):
            work = Path(tempfile.mkdtemp(prefix="ito-remount-")).resolve()
            try:
                check(probe, work, filesystem, live, shift)
            except subprocess.CalledProcessError as error:
                if error.cmd[0] != probe:
                    raise
                failures.append((filesystem, live, shift, error.cmd[1]))
            finally:
                # An unsuccessful detach leaves a directory and its image
                # for inspection. Never remove a mounted tree recursively.
                for path in (work / "profile.dmg", work / "occupied.dmg"):
                    if not path.with_suffix("").exists():
                        path.unlink(missing_ok=True)
                work.rmdir()
    require(not failures, f"remount failures (filesystem, live, shift, phase): {failures}")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))

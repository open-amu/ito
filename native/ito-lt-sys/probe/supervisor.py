"""Pin the three trial objects, observe the writer lock and bound pipe reads."""

import os
import time
from contextlib import contextmanager

if os.name == "nt":
    from windows_io import identity, locked, open_directory, open_file, ready, read_byte, write_byte

    KILLED = 1
else:
    import fcntl
    import selectors
    import signal
    import stat

    KILLED = -signal.SIGKILL

    def open_directory(path):
        return os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)

    def open_file(directory, name, write=False):
        flags = os.O_RDWR if write else os.O_RDONLY
        return os.open(name, flags | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)

    def identity(fd, directory=False):
        item = os.fstat(fd)
        if not directory and (not stat.S_ISREG(item.st_mode) or item.st_nlink != 1):
            raise ValueError("unexpected checkpoint object")
        return item.st_dev, item.st_ino

    @contextmanager
    def locked(directory):
        fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            yield
        finally:
            fcntl.flock(directory, fcntl.LOCK_UN)

    def read_byte(fd):
        return os.pread(fd, 1, 0)

    def write_byte(fd, value):
        return os.pwrite(fd, value, 0)

    def ready(pipe, deadline):
        with selectors.DefaultSelector() as selector:
            selector.register(pipe, selectors.EVENT_READ)
            remaining = deadline - time.monotonic()
            return remaining > 0 and bool(selector.select(remaining))


def exclusive(directory, after_kill=False):
    """Only Windows can report process exit before releasing a byte lock."""
    deadline = time.monotonic() + (15 if after_kill and os.name == "nt" else 0)
    while True:
        try:
            with locked(directory):
                return True
        except BlockingIOError:
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.01)


def custody(stack, directory, targets):
    parent = open_directory(directory)
    stack.callback(os.close, parent)
    objects = [identity(parent, directory=True)]
    files = {}
    for name in targets:
        fd = open_file(parent, name)
        stack.callback(os.close, fd)
        files[name] = fd
        objects.append(identity(fd))
    return parent, files, objects


def proof_line(fields):
    return " ".join(map(str, fields))

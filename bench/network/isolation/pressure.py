"""Never consume free space outside a newly created, size-limited disk image."""

from contextlib import contextmanager
import errno
import os

from bench.baseline.volumes import info, verify


LIMIT = 128 << 20


def check_target(properties, bytes_total):
    verify("full", properties)
    if (properties["BusProtocol"] != "Disk Image" or properties["Internal"] is not False
            or not 96 << 20 <= properties["TotalSize"] <= LIMIT
            or not 96 << 20 <= bytes_total <= LIMIT):
        raise ValueError("expected a bounded disposable image")


def fill(write):
    """Exhaust large extents first, then demand ENOSPC on a single APFS block."""
    block = os.urandom(1 << 20)
    written = 0
    for size in (len(block), 4096):
        while written < LIMIT:
            request = min(size, LIMIT - written)
            try:
                count = write(block[:request])
            except OSError as error:
                if error.errno != errno.ENOSPC:
                    raise
                if size == 4096 and written:
                    return written
                break
            if not 0 < count <= request:
                raise ValueError("invalid pressure write")
            written += count
    raise ValueError("missing disk exhaustion")


@contextmanager
def pressure(mount):
    if not os.path.ismount(mount) or mount.is_symlink():
        raise ValueError("missing disposable mount")
    device = mount.stat().st_dev
    root = os.open(mount, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        stats = os.fstatvfs(root)
        if os.fstat(root).st_dev != device or device == mount.parent.stat().st_dev:
            raise ValueError("unexpected storage device")
        check_target(info(mount), stats.f_frsize * stats.f_blocks)
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW
        handle = os.open("pressure", flags, 0o600, dir_fd=root)
        try:
            yield fill(lambda data: os.write(handle, data))
        finally:
            try:
                os.ftruncate(handle, 0)
            finally:
                os.close(handle)
                os.unlink("pressure", dir_fd=root)
    finally:
        os.close(root)

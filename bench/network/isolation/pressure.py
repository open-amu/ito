"""Never consume free space outside a newly created, size-limited disk image."""

from contextlib import contextmanager
import errno
import os
import stat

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


class PreparedImage:
    """One verified directory descriptor, one participant and one fill barrier."""

    def __init__(self, mount, root):
        self._mount = mount
        self._root = root
        self._identity = os.fstat(root)
        self._claimed = False
        self._injected = False
        # Bracket the sole diskutil call with local identity checks. The
        # path given to Rust must still name this root when injection begins.
        self._verify_root()
        self._properties = info(mount)
        self.verify()

    def _verify_root(self):
        if self._root is None or not os.path.ismount(self._mount):
            raise ValueError("missing disposable mount")
        current = self._mount.lstat()
        if (not stat.S_ISDIR(current.st_mode)
                or not os.path.samestat(current, self._identity)
                or not os.path.samestat(os.fstat(self._root), self._identity)
                or current.st_dev == self._mount.parent.stat().st_dev):
            raise ValueError("unexpected storage device")

    def verify(self):
        self._verify_root()
        stats = os.fstatvfs(self._root)
        check_target(self._properties, stats.f_frsize * stats.f_blocks)

    def claim(self):
        if self._claimed:
            raise ValueError("image already claimed")
        self._claimed = True
        self.verify()

    def path(self):
        if not self._claimed:
            raise ValueError("unclaimed image")
        self.verify()
        return self._mount

    def begin_fill(self):
        if not self._claimed or self._injected:
            raise ValueError("unexpected fill barrier")
        self._injected = True
        self.verify()
        return self._root

    def close(self):
        root, self._root = self._root, None
        if root is not None:
            os.close(root)


@contextmanager
def pin(mount):
    root = os.open(mount, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        prepared = PreparedImage(mount, root)
    except BaseException:
        os.close(root)
        raise
    try:
        yield prepared
    finally:
        prepared.close()


@contextmanager
def pressure(prepared):
    if type(prepared) is not PreparedImage:
        raise ValueError("missing prepared image")
    root = prepared.begin_fill()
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

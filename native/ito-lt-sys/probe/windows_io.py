"""Synchronous, non-inheritable Windows pins shared with the C++ disk probe."""

import ctypes as ct
import msvcrt
import os
import time
from contextlib import contextmanager
from ctypes.wintypes import BOOL, DWORD, HANDLE, LPCWSTR, LPVOID
from pathlib import Path

kernel = ct.WinDLL("kernel32", use_last_error=True)


def api(name, result, *args):
    function = getattr(kernel, name)
    function.restype = result
    function.argtypes = args
    return function


class Overlapped(ct.Structure):
    _fields_ = [("internal", ct.c_size_t), ("bytes", ct.c_size_t),
                ("offset", ct.c_uint64), ("event", HANDLE)]


class Standard(ct.Structure):
    _fields_ = [("allocated", ct.c_int64), ("size", ct.c_int64), ("links", DWORD),
                ("pending", ct.c_ubyte), ("directory", ct.c_ubyte)]


create = api("CreateFileW", HANDLE, LPCWSTR, DWORD, DWORD, LPVOID, DWORD, DWORD, HANDLE)
close = api("CloseHandle", BOOL, HANDLE)
info = api("GetFileInformationByHandleEx", BOOL, HANDLE, ct.c_int, LPVOID, DWORD)
final_path = api("GetFinalPathNameByHandleW", DWORD, HANDLE, LPVOID, DWORD, DWORD)
lock = api("LockFileEx", BOOL, HANDLE, DWORD, DWORD, DWORD, DWORD, ct.POINTER(Overlapped))
unlock = api("UnlockFileEx", BOOL, HANDLE, DWORD, DWORD, DWORD, ct.POINTER(Overlapped))
peek = api("PeekNamedPipe", BOOL, HANDLE, LPVOID, DWORD, LPVOID, ct.POINTER(DWORD), LPVOID)
open_process = api("OpenProcess", HANDLE, DWORD, BOOL, DWORD)
wait = api("WaitForSingleObject", DWORD, HANDLE, DWORD)

READ = 0x80000000
WRITE = 0x40000000
SHARE_READ_WRITE = 3
OPEN_EXISTING = 3
OPEN_ALWAYS = 4
OPEN_REPARSE_POINT = 0x00200000
BACKUP_SEMANTICS = 0x02000000
REPARSE_POINT = 0x400
INVALID_HANDLE = HANDLE(-1).value


def _open(path, *, directory=False, write=False, gate=False):
    flags = OPEN_REPARSE_POINT | (BACKUP_SEMANTICS if directory else 0)
    handle = create(str(path), READ | (WRITE if write else 0), SHARE_READ_WRITE, None,
                    OPEN_ALWAYS if gate else OPEN_EXISTING, flags, None)
    if handle == INVALID_HANDLE:
        raise ct.WinError(ct.get_last_error())
    try:
        mode = os.O_RDWR if write else os.O_RDONLY
        return msvcrt.open_osfhandle(handle, mode | os.O_BINARY | os.O_NOINHERIT)
    except BaseException:
        close(handle)
        raise


def open_directory(path):
    return _open(path, directory=True)


def _child(directory, name):
    # No delete sharing on the directory. Query the name from that live pin.
    buffer = ct.create_unicode_buffer(32768)
    length = final_path(msvcrt.get_osfhandle(directory), buffer, len(buffer), 0)
    if not 0 < length < len(buffer):
        raise ct.WinError(ct.get_last_error())
    return Path(buffer.value) / name


def open_file(directory, name, write=False):
    return _open(_child(directory, name), write=write)


def identity(fd, directory=False):
    handle = msvcrt.get_osfhandle(fd)
    standard = Standard()
    tag = (DWORD * 2)()
    # FILE_ID_INFO is the volume serial and two little-endian file ID halves.
    fields = (ct.c_uint64 * 3)()
    for kind, result in ((1, standard), (9, tag), (18, fields)):
        if not info(handle, kind, ct.byref(result), ct.sizeof(result)):
            raise ct.WinError(ct.get_last_error())
    if tag[0] & REPARSE_POINT or standard.pending or bool(standard.directory) != directory:
        raise ValueError("unexpected checkpoint object")
    if not directory and standard.links != 1:
        raise ValueError("linked checkpoint file")
    return tuple(fields)


@contextmanager
def locked(directory):
    fd = _open(_child(directory, ".ito-probe-lock"), write=True, gate=True)
    try:
        identity(fd)
        handle = msvcrt.get_osfhandle(fd)
        request = Overlapped(offset=1 << 62)
        # LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY.
        if not lock(handle, 3, 0, 1, 0, ct.byref(request)):
            code = ct.get_last_error()
            if code == 33:  # ERROR_LOCK_VIOLATION
                raise BlockingIOError("directory lock held")
            raise ct.WinError(code)
        try:
            yield
        finally:
            if not unlock(handle, 0, 1, 0, ct.byref(request)):
                raise ct.WinError(ct.get_last_error())
    finally:
        os.close(fd)


def read_byte(fd):
    # Only this supervisor uses its independent descriptor.
    os.lseek(fd, 0, os.SEEK_SET)
    return os.read(fd, 1)


def write_byte(fd, value):
    os.lseek(fd, 0, os.SEEK_SET)
    return os.write(fd, value)


def ready(pipe, deadline):
    handle = msvcrt.get_osfhandle(pipe.fileno())
    available = DWORD()
    while time.monotonic() < deadline:
        if not peek(handle, None, 0, None, ct.byref(available), None):
            code = ct.get_last_error()
            if code == 109:  # ERROR_BROKEN_PIPE, let the reader observe EOF.
                return True
            raise ct.WinError(code)
        if available.value:
            return True
        time.sleep(0.002)
    return False


def reaped(pid):
    # os.kill(pid, 0) would terminate a live Windows process.
    handle = open_process(0x00100000, False, pid)  # SYNCHRONIZE
    if not handle:
        if ct.get_last_error() == 87:  # ERROR_INVALID_PARAMETER, no such PID
            return True
        raise ct.WinError(ct.get_last_error())
    try:
        return wait(handle, 0) == 0
    finally:
        close(handle)

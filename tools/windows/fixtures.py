"""Check fixture identity independently before asking the adapter to reject it."""

from contextlib import contextmanager, nullcontext
import ctypes as ct
from ctypes import wintypes as w
import os
from pathlib import Path, PureWindowsPath
import re
import stat
import tempfile


def api(library, name, result, *args):
    function = getattr(ct.WinDLL(library, use_last_error=True), name)
    function.restype = result
    function.argtypes = args
    return function


def require_admin():
    if os.environ.get("GITHUB_ACTIONS") != "true" or not api("shell32", "IsUserAnAdmin", w.BOOL)():
        raise ValueError("symbolic links and short names require an elevated CI runner")


def free_letter():
    query = api("kernel32", "QueryDosDeviceW", w.DWORD, w.LPCWSTR, w.LPWSTR, w.DWORD)
    buffer = ct.create_unicode_buffer(32768)
    for letter in "ZYXWVUTSRQPONMLKJIHGFED":
        device = letter + ":"
        if not query(device, buffer, len(buffer)):
            if ct.get_last_error() == 2:  # ERROR_FILE_NOT_FOUND
                return device
            raise ct.WinError(ct.get_last_error())
    raise ValueError("no unused drive letter for the subst check")


@contextmanager
def substituted():
    # A local DOS device is a subst drive. Suppress notifications and remove
    # only the exact target we defined, even when the test process fails.
    define = api("kernel32", "DefineDosDeviceW", w.BOOL, w.DWORD, w.LPCWSTR, w.LPCWSTR)
    raw, remove, exact, quiet = 1, 2, 4, 8
    with tempfile.TemporaryDirectory() as parent:
        drive = free_letter()
        target = "\\??\\" + parent
        if not define(raw | quiet, drive, target):
            raise ct.WinError(ct.get_last_error())
        try:
            if not os.path.samefile(parent, drive + "\\"):
                raise ValueError("unexpected subst drive target")
            yield {"ITO_SUBST_DRIVE": drive, "ITO_SUBST_PARENT": parent}
        finally:
            if not define(raw | quiet | remove | exact, drive, target):
                raise ct.WinError(ct.get_last_error())


@contextmanager
def pin_directory(path):
    # Match the adapter's directory read rights, deny deletion and open the
    # reparse point itself. An ACL denial is not a successful redirect test.
    create = api("kernel32", "CreateFileW", w.HANDLE, w.LPCWSTR, w.DWORD, w.DWORD,
                 w.LPVOID, w.DWORD, w.DWORD, w.HANDLE)
    close = api("kernel32", "CloseHandle", w.BOOL, w.HANDLE)
    directory_read = 0x0012_00A1  # synchronize, control, attributes, traverse, list
    backup_semantics, open_reparse = 0x0200_0000, 0x0020_0000
    handle = create(str(path), directory_read, 3, None, 3, backup_semantics | open_reparse, None)
    if handle == w.HANDLE(-1).value:
        raise ct.WinError(ct.get_last_error())
    try:
        yield handle
    finally:
        if not close(handle):
            raise ct.WinError(ct.get_last_error())


def directory_tag(path):
    # Query the reparse tag itself without traversing the final directory
    # or asking a cloud provider to read the contents.
    find = api("kernel32", "FindFirstFileW", w.HANDLE, w.LPCWSTR, ct.POINTER(w.WIN32_FIND_DATAW))
    close = api("kernel32", "FindClose", w.BOOL, w.HANDLE)
    entry = w.WIN32_FIND_DATAW()
    handle = find(str(path), ct.byref(entry))
    if handle == w.HANDLE(-1).value:
        raise ct.WinError(ct.get_last_error())
    if not close(handle):
        raise ct.WinError(ct.get_last_error())
    if not entry.dwFileAttributes & stat.FILE_ATTRIBUTE_DIRECTORY:
        raise ValueError("expected a directory fixture")
    return entry.dwFileAttributes, entry.dwReserved0


def mounted(path):
    volume = api("kernel32", "GetVolumeNameForVolumeMountPointW", w.BOOL,
                 w.LPCWSTR, w.LPWSTR, w.DWORD)
    name = ct.create_unicode_buffer(64)
    return bool(volume(str(path) + "\\", name, len(name)) and name.value.startswith("\\\\?\\Volume{"))


def placeholder(attributes, tag):
    describe = api("cldapi", "CfGetPlaceholderStateFromAttributeTag", w.DWORD, w.DWORD, w.DWORD)
    placeholder_state = describe(attributes, tag)
    return placeholder_state != 0xFFFF_FFFF and bool(placeholder_state & 1)  # CF_PLACEHOLDER_STATE_PLACEHOLDER


def external(kind, value):
    path = PureWindowsPath(value)
    if (not re.fullmatch("[a-zA-Z]:", path.drive) or not path.is_absolute()
            or any(part.endswith((" ", ".")) or re.search(r'[:*?"<>|]', part)
                   for part in path.parts[1:])):
        raise ValueError("expected an absolute drive path without patterns or aliases")
    drive_type = api("kernel32", "GetDriveTypeW", w.UINT, w.LPCWSTR)
    if kind == "network":
        if len(path.parts) != 1 or drive_type(path.anchor) != 4 or not Path(path).is_dir():
            raise ValueError("expected a connected mapped drive root")
    else:
        if len(path.parts) == 1 or drive_type(path.anchor) != 3:
            raise ValueError("expected a directory on a fixed drive")
        for ancestor in reversed(tuple(path.parents)[:-1]):
            if directory_tag(ancestor)[0] & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError("unexpected redirection above the fixture")
        attributes, tag = directory_tag(path)
        if kind == "mount":
            if tag != stat.IO_REPARSE_TAG_MOUNT_POINT or not mounted(path):
                raise ValueError("expected a volume mounted in a directory")
        elif kind != "cloud" or not placeholder(attributes, tag):
            raise ValueError("expected a Cloud Files placeholder directory")
    return {"ITO_WINDOWS_FIXTURE": str(path)}


@contextmanager
def verified_fixture(kind, value):
    environment = external(kind, value)
    path = environment["ITO_WINDOWS_FIXTURE"]
    # A mapped drive's device type is checked by the Rust volume query.
    # For directory fixtures keep the verified entry pinned across Cargo.
    with nullcontext() if kind == "network" else pin_directory(path):
        if kind != "network":
            external(kind, path)
        yield environment
        external(kind, path)

"""Register only a fresh test tree. Never update a provider or connect one."""

from contextlib import contextmanager
import ctypes as ct
from ctypes import wintypes as w
from pathlib import Path
import stat

from fixtures import api, directory_tag, pin_directory
from volume import local_directory


class Registration(ct.Structure):
    # CF_SYNC_REGISTRATION. Leave the optional file identity and provider GUID empty.
    _fields_ = [("size", w.DWORD), ("name", w.LPCWSTR), ("version", w.LPCWSTR),
                ("identity", w.LPCVOID), ("length", w.DWORD), ("file", w.LPCVOID),
                ("file_length", w.DWORD), ("provider", ct.c_byte * 16)]


class Policies(ct.Structure):
    # CF_SYNC_POLICIES. Hydration and population each have two 16-bit fields.
    _fields_ = [("size", w.DWORD), ("hydration", w.WORD), ("hydration_flags", w.WORD),
                ("population", w.WORD), ("population_flags", w.WORD), ("in_sync", w.DWORD),
                ("hard_link", w.DWORD), ("placeholders", w.DWORD)]


def membership(path):
    query = api("cldapi", "CfGetSyncRootInfoByHandle", w.DWORD, w.HANDLE, w.DWORD,
                w.LPVOID, w.DWORD, w.LPVOID)
    root_id = ct.c_int64()  # CF_SYNC_ROOT_INFO_BASIC
    with pin_directory(path) as handle:
        result = query(handle, 0, ct.byref(root_id), ct.sizeof(root_id), None)
    if result == 0:
        return root_id.value
    # Local NTFS may report INVALID_FUNCTION before the first registration.
    if result in (0x80070001, 0x80070178, 0x80070186):
        return None
    raise ValueError(f"failed to query sync membership ({result:#x})")


@contextmanager
def sync_root(scratch):
    if not local_directory(scratch) or membership(scratch) is not None:
        raise ValueError("expected a local temporary directory outside sync roots")
    root = Path(scratch) / "sync"
    child = root / "nested"
    root.mkdir()
    child.mkdir()
    register = api("cldapi", "CfRegisterSyncRoot", w.DWORD, w.LPCWSTR,
                   ct.POINTER(Registration), ct.POINTER(Policies), w.DWORD)
    unregister = api("cldapi", "CfUnregisterSyncRoot", w.DWORD, w.LPCWSTR)
    identity = ct.create_string_buffer(b"Ito temporary sync root")
    registration = Registration(ct.sizeof(Registration), "Ito test", "1.0",
                                ct.addressof(identity), ct.sizeof(identity))
    always_full = 3
    policies = Policies(ct.sizeof(Policies), hydration=always_full, population=always_full)
    with pin_directory(root):
        result = register(str(root), ct.byref(registration), ct.byref(policies), 0)
        if result:
            raise ValueError(f"failed to register temporary sync root ({result:#x})")
        try:
            registered = membership(root)
            if (registered is None or membership(child) != registered
                    or directory_tag(child)[0] & stat.FILE_ATTRIBUTE_REPARSE_POINT):
                raise ValueError("unmarked child needs the temporary sync root")
            yield {"ITO_SYNC_CHILD": str(child)}
        finally:
            result = unregister(str(root))
            if result:
                raise ValueError(f"failed to unregister temporary sync root ({result:#x})")
        if membership(child) is not None:
            raise ValueError("temporary sync membership survived unregistration")

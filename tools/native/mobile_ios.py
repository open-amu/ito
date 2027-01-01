"""Use only a fresh iOS simulator to check the generated bindings and writer custody."""

from contextlib import closing
import os
from pathlib import Path
import re
import runpy
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import UUID

from sources import require


# Reuse the network probe's runtime selection, ad hoc bundle and install budget.
_store = runpy.run_path(str(Path(__file__).resolve().parents[1] / "network/store_ios.py"))
create, simulator, install = (_store[name] for name in ("create", "simulator", "install"))


def build(archive: Path, generated: Path, folder: Path) -> Path:
    binary = folder / "MobileProbe"
    sdk = subprocess.check_output(
        ["xcrun", "--sdk", "iphonesimulator", "--show-sdk-path"], text=True).strip()
    subprocess.run([
        "xcrun", "--sdk", "iphonesimulator", "swiftc", "-sdk", sdk,
        "-target", "arm64-apple-ios15.0-simulator", "-parse-as-library",
        "-module-cache-path", str(folder / "modules"),
        "-Xcc", f"-fmodule-map-file={generated / 'ito_profileFFI.modulemap'}",
        str(generated / "ito_profile.swift"), str(Path(__file__).with_suffix(".swift")),
        str(Path(__file__).with_name("mobile_choices.swift")),
        str(archive), "-lc++", "-framework", "Security", "-framework", "SystemConfiguration",
        "-o", str(binary),
    ], check=True)
    require(binary.stat().st_size > 0, "empty simulator probe")
    return binary


def copy_database(source: Path, folder: Path) -> Path:
    """Inspect a copy only after termination, without opening the app's database."""
    folder.mkdir()
    destination = folder / "tasks.db"
    shutil.copyfile(source, destination)
    wal = source.with_name("tasks.db-wal")
    if wal.exists():
        shutil.copyfile(wal, folder / wal.name)
    return destination


def snapshot(documents: Path, folder: Path, name: str) -> tuple:
    destination = copy_database(documents / "private/tasks.db", folder / name)
    intent = ("run", 2) if name == "writer" else ("removed", 3)
    with closing(sqlite3.connect(destination)) as db:
        rows = db.execute("""
            SELECT t.task_id, c.output_id, x.execution_id, x.generation, b.binding_id,
                   b.instance_id, b.instance_epoch, (SELECT count(*) FROM executions),
                   (SELECT count(*) FROM bindings)
            FROM tasks t JOIN claims c USING(task_id)
              JOIN executions x USING(task_id, execution_id)
              JOIN bindings b USING(execution_id)
            WHERE t.desired=? AND t.control_version=? AND t.released=0
              AND t.checkpoint_serial IS NOT NULL
              AND x.active=1 AND b.active=1
              AND (SELECT count(*) FROM tasks)=1 AND (SELECT count(*) FROM claims)=1
              AND (SELECT clean FROM shutdown_marker WHERE singleton=1)=0
              AND NOT EXISTS (SELECT 1 FROM session_exits)
        """, intent).fetchall()
    require(len(rows) == 1, "expected one retained writer")
    return rows[0]


def choice_snapshot(documents: Path, folder: Path, name: str, version: int) -> tuple:
    """One claim spans the new selection, writer and outstanding recheck."""
    destination = copy_database(documents / "choices/tasks.db", folder / name)
    expected = dict(version=version, desired="paused" if version == 2 else "run",
                    recheck="retiring" if version == 4 else "idle",
                    writer=version >= 3, request=version == 4)
    with closing(sqlite3.connect(destination)) as db:
        rows = db.execute("""
            SELECT t.task_id, c.output_id, x.execution_id, x.generation,
                   b.binding_id, b.instance_id, b.instance_epoch, r.operation_id
            FROM tasks t JOIN claims c USING(task_id, output_id)
              JOIN executions x USING(task_id, execution_id)
              LEFT JOIN bindings b ON b.execution_id=x.execution_id AND b.active=1
              LEFT JOIN recheck_requests r ON r.execution_id=x.execution_id
                AND r.task_id=t.task_id AND r.control_version=t.control_version
                AND r.finished_seq IS NULL
            WHERE t.desired=:desired AND t.control_version=:version AND t.recheck=:recheck
              AND t.released=0 AND x.active=1
              AND (SELECT count(*) FROM tasks)=1 AND (SELECT count(*) FROM claims)=1
              AND (SELECT count(*) FROM executions)=1
              AND (t.checkpoint_serial IS NOT NULL)=:writer
              AND (b.binding_id IS NOT NULL)=:writer AND (SELECT count(*) FROM bindings)=:writer
              AND (r.operation_id IS NOT NULL)=:request AND (SELECT count(*) FROM recheck_requests)=:request
              AND (SELECT clean FROM shutdown_marker WHERE singleton=1)=0
              AND NOT EXISTS (SELECT 1 FROM session_exits)
        """, expected).fetchall()
    require(len(rows) == 1, f"unexpected iOS {name} custody")
    return rows[0]


def choices(device: str, identifier: str, documents: Path, folder: Path):
    claim = writer = request = None
    for version, names in ((2, ("select", "selected", "selectedAgain")),
                           (3, ("running",)),
                           (4, ("recheck", "checked", "checkedAgain"))):
        for name in names:
            phase(device, identifier, documents, name)
            row = choice_snapshot(documents, folder, name, version)
            if name == "select":
                claim = row[:4]
            if name == "running":
                writer = row[4:7]
            if name == "recheck":
                request = row[7]
            require(row[:4] == claim, "selection lost its claim")
            require(version == 2 or row[4:7] == writer, "recheck replaced the writer")
            require(row[7] == request, "recheck request changed on reopen")


def phase(device: str, identifier: str, documents: Path, name: str):
    print("iOS simulator engine phase", name, flush=True)
    marker = documents / name
    failed = documents / "failed"
    require(not marker.exists() and not failed.exists(), "unexpected prior result")
    env = dict(os.environ, SIMCTL_CHILD_ITO_MOBILE_PHASE=name)
    simulator("launch", device, identifier, env=env)
    deadline = time.monotonic() + 30
    while not marker.exists():
        if failed.exists():
            reason = failed.read_text(encoding="ascii")
            require(re.fullmatch(r"[a-zA-Z0-9-]{1,50}", reason), "invalid probe result")
            raise ValueError(f"iOS {name} failed: {reason}")
        require(time.monotonic() < deadline, f"iOS {name} not confirmed")
        time.sleep(0.1)
    require(marker.read_bytes() == b"ok", "invalid phase marker")
    # The profile has parked with no shutdown callback. Only this process
    # on our new simulator can be terminated through this identifier.
    simulator("terminate", device, identifier)


def exercise(archive: Path, generated: Path):
    with tempfile.TemporaryDirectory(prefix="ito-mobile-") as directory:
        folder = Path(directory)
        binary = build(archive, generated, folder)
        device = create()
        require(str(UUID(device)) == device.lower(), "expected a new simulator identifier")
        try:
            simulator("boot", device)
            simulator("bootstatus", device, timeout=240)
            identifier = install(binary, device, folder)
            documents = Path(simulator("get_app_container", device, identifier, "data")) / "Documents"
            original = None
            for name in ("writer", "remove", "reopen", "repeat"):
                phase(device, identifier, documents, name)
                owner = snapshot(documents, folder, name)
                if original is None:
                    original = owner
                require(owner == original, "writer was replaced without exit evidence")
            choices(device, identifier, documents, folder)
        finally:
            try:
                simulator("shutdown", device)
            finally:
                simulator("delete", device)
    print("PASS: iOS simulator clean shutdown and retained claims after removal, selection and recheck")

"""Boot one new simulator for the synthetic owner-death test. Never use a paired device."""

import json
import os
from pathlib import Path
import plistlib
import secrets
import shutil
import subprocess
import tempfile
import time


def simulator(*argv, env=None, timeout=90):
    result = subprocess.run(["xcrun", "simctl", *argv], check=True, env=env,
                            text=True, stdout=subprocess.PIPE, timeout=timeout)
    return result.stdout.strip()


def create():
    installed = json.loads(simulator("list", "runtimes", "--json"))["runtimes"]
    choices = [item for item in installed if item.get("isAvailable") and item["platform"] == "iOS"]
    runtime = max(choices, key=lambda item: tuple(map(int, item["version"].split("."))))
    phone = next(item for item in runtime["supportedDeviceTypes"] if item["name"].startswith("iPhone"))
    label = "ito-store-" + secrets.token_hex(6)
    return simulator("create", label, phone["identifier"], runtime["identifier"])


def install(binary, device, folder):
    identifier = "io.github.openamu.ito.storeprobe"
    app = folder / "StoreProbe.app"
    app.mkdir()
    shutil.copy2(binary, app / "StoreProbe")
    info = dict(CFBundlePackageType="APPL", CFBundleIdentifier=identifier,
                CFBundleExecutable="StoreProbe", CFBundleShortVersionString="1.0",
                CFBundleName="StoreProbe", CFBundleVersion="1", UIDeviceFamily=[1],
                CFBundleSupportedPlatforms=["iPhoneSimulator"], MinimumOSVersion="15.0")
    (app / "Info.plist").write_bytes(plistlib.dumps(info))
    # Ad hoc simulator signature. No provisioning profile or signing identity.
    subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
    # A new simulator can still be slow to install its first app after
    # bootstatus. Allow the boot budget once. A timeout leaves installation
    # uncertain, so fail and discard this device without repeating the call.
    simulator("install", device, str(app), timeout=240)
    return identifier


def exercise(device, identifier):
    documents = Path(simulator("get_app_container", device, identifier, "data")) / "Documents"
    profile = str(secrets.randbits(62) + 2)
    for role, marker in (("provision", "ready"), ("verify", "verified")):
        print("iOS simulator phase", role, flush=True)
        env = dict(os.environ, SIMCTL_CHILD_ITO_ISOLATED_STORE_TEST=role,
                   SIMCTL_CHILD_ITO_TEST_PROFILE=profile)
        simulator("launch", "--terminate-running-process", device, identifier, env=env)
        deadline = time.monotonic() + 30
        while not (documents / marker).exists():
            if (documents / "failed").exists():
                line = int((documents / "failed").read_text())
                raise RuntimeError(f"probe assertion failed at line {line}")
            if time.monotonic() > deadline:
                raise RuntimeError("simulator did not confirm " + marker)
            time.sleep(0.1)
        if role == "provision":
            # The probe has parked forever. Terminate only this app on this
            # disposable simulator, without granting any shutdown callback.
            simulator("terminate", device, identifier)


def check(binary, exercise_trust):
    with tempfile.TemporaryDirectory(prefix="ito-store-") as directory:
        device = create()
        try:
            simulator("boot", device)
            simulator("bootstatus", device, timeout=240)
            identifier = install(binary, device, Path(directory))
            exercise(device, identifier)
            exercise_trust(lambda *args: simulator("spawn", device, *args))
        finally:
            try:
                simulator("shutdown", device)
            finally:
                simulator("delete", device)

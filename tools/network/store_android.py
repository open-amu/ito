"""Build the Android host companion and exercise it on a new CI-only emulator."""

import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time
import zipfile


SOURCE = Path(__file__).resolve().parents[2] / "adapters/ito-credentials/android"
APP = "io.github.openamu.ito.storeprobe"
ACTIVITY = APP + "/io.github.openamu.ito.StoreProbe"
IMAGE = "system-images;android-35;google_apis;x86_64"


def run(*argv, **options):
    return subprocess.run(argv, check=True, timeout=120, **options)


def package(directory, api, build):
    classes = directory / "classes"
    classes.mkdir()
    jar = api / "android.jar"
    run("javac", "--release", "17", "-Werror", "-Xlint:all", "-cp", jar, "-d", classes,
        SOURCE / "io/github/openamu/ito/SourceKeyStore.java", SOURCE / "tests/StoreProbe.java")
    run(build / "d8", "--min-api", "24", "--lib", jar, "--output", directory,
        *classes.rglob("*.class"))
    raw = directory / "unsigned.apk"
    run(build / "aapt2", "link", "-I", jar, "--manifest", SOURCE / "tests/AndroidManifest.xml",
        "-o", raw)
    with zipfile.ZipFile(raw, "a") as apk:
        apk.write(directory / "classes.dex", "classes.dex")
    output = directory / "probe.apk"
    run(build / "zipalign", "4", raw, output)
    signing = directory / "throwaway.p12"
    run("keytool", "-genkeypair", "-keystore", signing, "-storepass", "temporary",
        "-keyalg", "RSA", "-alias", "probe", "-dname", "CN=Ephemeral", "-validity", "1")
    run(build / "apksigner", "sign", "--ks", signing, "--ks-pass", "pass:temporary", output)
    return output


def await_boot(adb):
    # ADB may report a device before adbd restarts during the first boot.
    # Retry only this read. Never replay an installation or provisioning.
    deadline = time.monotonic() + 180
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            ready = subprocess.run([*adb, "shell", "getprop", "sys.boot_completed"],
                                   check=True, capture_output=True, timeout=min(remaining, 10))
            if ready.stdout.strip() == b"1":
                return
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            pass
        time.sleep(min(2, remaining))
    raise RuntimeError("disposable emulator failed to boot")


def exercise(adb, apk, name):
    await_boot(adb)
    avd = run(*adb, "emu", "avd", "name", capture_output=True, text=True)
    if avd.stdout.partition("\n")[0].strip() != name:
        raise RuntimeError("refusing an unrelated emulator")
    run(*adb, "install", apk)
    for role, marker in (("provision", "ready"), ("verify", "verified")):
        run(*adb, "shell", "am", "start", "-W", "-n", ACTIVITY, "--es", "role", role)
        deadline = time.monotonic() + 30
        while True:
            probe = subprocess.run([*adb, "shell", "run-as", APP, "test", "-s", "files/" + marker],
                                   timeout=10, capture_output=True)
            if not probe.returncode:
                break
            if time.monotonic() > deadline:
                raise RuntimeError("Android fixture failed at " + role)
            time.sleep(0.25)
        run(*adb, "shell", "am", "force-stop", APP)


def check():
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise RuntimeError("requires an isolated hosted Android runner")
    sdk = Path(os.environ["ANDROID_HOME"])
    with tempfile.TemporaryDirectory(prefix="ito-store-") as work:
        root = Path(work)
        apk = package(root, sdk / "platforms/android-35", sdk / "build-tools/35.0.0")
        os.environ["ANDROID_AVD_HOME"] = str(root / "avd")
        (root / "avd").mkdir()
        name = "ito-store-" + secrets.token_hex(4)
        run("avdmanager", "create", "avd", "-n", name, "-k", IMAGE, input=b"no\n")
        adb = [sdk / "platform-tools/adb", "-s", "emulator-5554"]
        emulator = [sdk / "emulator/emulator", "-avd", name, "-port", "5554", "-no-window",
                    "-no-snapshot", "-no-audio", "-no-boot-anim", "-gpu", "swiftshader_indirect"]
        with subprocess.Popen(emulator) as device:
            try:
                exercise(adb, apk, name)
            finally:
                device.terminate()
                try:
                    device.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    device.kill()

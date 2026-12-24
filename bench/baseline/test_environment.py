"""Recorded command shapes are reduced to checks, never copied into the archive."""

import unittest

from bench.baseline import environment
from bench.baseline.preflight import inspect, volume

ROOT = "/Volumes/ItoBench"
OBSERVATIONS = {
    "pmset -g batt": "Now drawing from 'AC Power'\n -InternalBattery-0 91%",
    "pmset -g": "Currently in use:\n powermode            0",
    "pmset -g assertions": "\n".join(f" pid 47(caffeinate): [0x01] 00:00:00 {kind} named:"
                                     for kind in ("PreventUserIdleSystemSleep", "PreventSystemSleep",
                                                  "PreventDiskIdle")),
    "pmset -g therm": "Note: No thermal warning level has been recorded\n"
                      "Note: No performance warning level has been recorded\n"
                      "Note: No CPU power status has been recorded",
    "mdutil -s " + ROOT: ROOT + ":\n\tIndexing disabled.",
    "tmutil status": "Backup session status:\n{\n    Running = 0;\n}",
    "tmutil isexcluded " + ROOT: "[Excluded]  " + ROOT,
    "tmutil listlocalsnapshots " + ROOT: "Snapshots for disk /Volumes/ItoBench:",
    "defaults read /Library/Preferences/com.apple.SoftwareUpdate":
        "{\n  AutomaticDownload = 0;\n  AutomaticallyInstallMacOSUpdates = 0;\n}",
    "ps -A -o pid=,ppid=,%cpu=": "1 0 0.0\n4 8 90.1\n8 1 50.0\n47 4 0.5\n9 47 70.0",
    "df -k " + ROOT: "Filesystem 1024-blocks Used Available Capacity iused ifree %iused Mounted on\n"
                     "/dev/disk3s8 20 5 15 25% 1 9 10% /Volumes/ItoBench",
}


def check(planned=10240, **changes):
    return inspect(4, 47, planned, read=lambda *args: {**OBSERVATIONS, **changes}[" ".join(args)])


class HostChecks(unittest.TestCase):
    def test_only_the_same_data_volume_alias_counts_as_the_requested_mount(self):
        key = "mdutil -s " + ROOT
        value = "/System/Volumes/Data" + OBSERVATIONS[key]
        self.assertTrue(check(**{key: value})["valid"])
        self.assertFalse(check(**{key: value.replace("ItoBench", "Other")})["valid"])

    def test_exact_space_and_load_bounds_pass_and_nested_work_is_not_charged(self):
        sample = check()
        self.assertTrue(sample["valid"])
        self.assertEqual((sample["external_cpu"], sample["external_processes"]), (50, 2))
        self.assertFalse(check(10241)["valid"])
        self.assertFalse(check(**{"ps -A -o pid=,ppid=,%cpu=": "4 1 1.0\n8 1 50.1"})["valid"])
        self.assertNotIn("disk3", str(sample))

    def test_unknown_or_incomplete_evidence_cannot_approve_a_round(self):
        for key in OBSERVATIONS:
            with self.subTest(command=key):
                self.assertFalse(check(**{key: ""})["valid"])
        def fail(*_):
            raise OSError("private path")
        self.assertEqual(inspect(1, 2, 3, fail), {"valid": False, "probe_failed": True})

    def test_sleep_guards_are_required_from_the_owned_process_only(self):
        text = OBSERVATIONS["pmset -g assertions"]
        self.assertFalse(environment.assertions(text, 48))
        self.assertFalse(environment.assertions(text.replace("47", "48", 1), 47))

    def test_updates_thermal_pressure_snapshots_and_low_power_reject_the_whole_round(self):
        for prefix, before, after in [
                ("defaults", "InstallMacOSUpdates = 0", "InstallMacOSUpdates = 1"),
                ("tmutil list", ":", ":\nsnapshot"),
                ("tmutil status", "0", "1"), ("tmutil isexcluded", "Excluded", "Included"),
                ("pmset -g therm", "No CPU", "Warning CPU"),
                ("pmset -g batt", "AC Power", "Battery Power"),
                ("mdutil", "disabled", "enabled")]:
            key = next(key for key in OBSERVATIONS if key.startswith(prefix))
            self.assertFalse(check(**{key: OBSERVATIONS[key].replace(before, after)})["valid"])
        for name in ("lowpowermode", "powermode"):
            self.assertFalse(check(**{"pmset -g": name + " 1"})["power"])

    def test_an_alias_external_disk_reserved_space_or_unbounded_volume_is_rejected(self):
        info = dict(Internal=True, SolidState=True, GlobalPermissionsEnabled=True, Writable=True,
                    FilesystemName="APFS", FilesystemType="apfs", MountPoint=ROOT,
                    VolumeName="ItoBench", FileVault=False, DeviceIdentifier="d1",
                    APFSContainerReference="d")
        details = dict(DeviceIdentifier="d1", CapacityReserve=0, CapacityQuota=200_000_000_000)
        metadata = {"Containers": [{"ContainerReference": "d", "Volumes": [details]}]}
        self.assertEqual(volume(info, metadata)["quota_bytes"], details["CapacityQuota"])
        for field in ("Internal", "GlobalPermissionsEnabled", "MountPoint", "FilesystemName",
                      "DeviceIdentifier", "APFSContainerReference"):
            with self.assertRaises(ValueError):
                volume({**info, field: False}, metadata)
        for field, amount in (("CapacityQuota", 0), ("CapacityReserve", 1)):
            with self.assertRaises(ValueError):
                volume(info, {"Containers": [{"ContainerReference": "d",
                                              "Volumes": [{**details, field: amount}]}]})

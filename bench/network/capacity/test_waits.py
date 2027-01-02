"""Check the receiver independently before comparing any paired latency or traffic."""

import unittest
from check import ProtocolError


def report(arm, received=32 << 20):
    fields = ["verified", "9000000000", str(received)]
    if arm != "control":
        for index in range(24):
            offset = index << 18
            if arm == "seek" and index >= 4:
                window = min(3, index // 4)
                offset = ([0, 16, 4, 28][window] << 20) + ((index - 4 * window) << 18)
            fields.append(f"{offset},{index * 101000000},{index + 1}")
    return " ".join(fields).encode()


class Waits(unittest.TestCase):
    def test_missing_reordered_and_double_replies_cannot_replace_a_complete_playback(self):
        import waits
        size = 32 << 20
        line = report("seek")
        self.assertEqual(waits.parse(line, "seek", size)["reads"][4]["offset"], 16 << 20)
        for bad in (report("linear"), report("control"), line.rsplit(b" ", 1)[0], line + b" 0,0,1",
                    report("seek", size + 16384), line.replace(b"verified", b"cancelled"),
                    line.replace(b"101000000,", b"100000000,"), line.replace(b",24", b",0"),
                    line.replace(b",1 ", b",NaN "), line.replace(b"9000000000", b"7999999999"),
                    line.replace(b"0,0,1 ", b"0,3906250,1 ")):
            with self.subTest(bad=bad[:48]), self.assertRaises(ProtocolError):
                waits.parse(bad, "seek", size)
        with self.assertRaises(ProtocolError):
            waits.parse(report("control", size + 16384), "control", size + 16384)
        with self.assertRaises(ProtocolError):
            waits.parse(report("linear", size - 16384), "linear", size - 16384)

    def test_each_group_keeps_its_own_control_and_separates_seeks_from_steady_reads(self):
        import waits
        samples = []
        for size, group, arm in waits.matrix():
            total = (32 << 20) + (16384 if arm == "seek" else 0)
            parsed = waits.parse(report(arm, total), arm, total)
            parsed["have_ns"] = parsed["completion_ns"] = (8 + group) * (2 if arm == "linear" else 1) * 10**9
            samples.append(dict(piece_bytes=size, group=group, arm=arm, **parsed,
                                cpu_ns=100000000, disk_bytes=32000000, valid=True))
        self.assertEqual(len(samples), 54)
        results = waits.summary(samples)
        self.assertEqual(len(results), 9)
        for row in results:
            if row["arm"] == "control":
                self.assertNotIn("first_ns", row)
                continue
            self.assertEqual(row["first_ns"], [1, 1])
            if row["arm"] == "seek":
                self.assertEqual(row["seek_ns"], [9, 13])
                self.assertEqual(row["extra_bytes"], [16384] * 6)
                self.assertEqual(row["sequential_ns"], [14, 23])
            else:
                self.assertEqual(row["ratios"], [2] * 6)
                self.assertEqual(row["have_ratios"], [2] * 6)
                self.assertEqual(row["sequential_ns"], [13, 23])
        for damaged in (samples[:-1], samples + samples[:1], [samples[1], samples[0], *samples[2:]],
                        [dict(samples[0], valid=False), *samples[1:]]):
            with self.assertRaises(ProtocolError):
                waits.summary(damaged)

    def test_a_kill_after_the_verification_reply_never_counts_as_clean_shutdown(self):
        import tempfile
        import time
        from pathlib import Path
        from check import finish, measured, message, send
        import waits

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / "client"
            with measured(Path("/bin/sh"), root) as child:
                line = report("control")
                send(child, b"echo " + line + b"\nread -r reply\n")
                data = message(child, time.monotonic() + 5)
                self.assertEqual(data, line)
                self.assertEqual(waits.parse(data, "control", 32 << 20)["duplicate_bytes"], 0)
                child.kill()
                with self.assertRaisesRegex(ProtocolError, "unexpected process exit"):
                    finish(child, time.monotonic() + 5)
            self.assertIsNotNone(child.returncode)
        self.assertFalse(root.exists())

"""A native package needs the right platform, one engine and a system libc."""

import unittest
from mobile import check_android, check_exports, check_apple, EXPORTS


class MobileTests(unittest.TestCase):
    def test_mobile_libraries_require_each_managed_export_exactly_once(self):
        for platform in ("ios", "android"):
            lines = ["00000 T " + ("_" if platform == "ios" else "") + s for s in EXPORTS]
            check_exports("\n".join(lines), platform == "ios")
            for incorrect in (lines[1:], lines + lines, []):
                with self.assertRaises(ValueError):
                    check_exports("\n".join(incorrect), platform == "ios")

    def test_android_rejects_statically_embedded_libc_and_small_page_alignment(self):
        good = " Machine: AArch64\n (NEEDED) Shared library: [libc.so]\n LOAD ... 0x4000\n"
        check_android(good)
        for data in (good.replace("libc.so", "libfoo.so"), good.replace("0x4000", "0x1000"),
                     good.replace("AArch64", "ARM"), good.split(" LOAD")[0],
                     good + " (NEEDED) Shared library: [libc++_shared.so]\n"):
            with self.assertRaises(ValueError):
                check_android(data)

    def test_the_apple_simulator_and_device_are_not_interchangeable(self):
        for target in ("IOS", "IOSSIMULATOR"):
            check_apple(f"platform {target}\nminos 15.0", target)
            for data in ("platform MACOS\nminos 15.0", "platform IOS\nminos 13.0", ""):
                with self.assertRaises(ValueError):
                    check_apple(data, target)

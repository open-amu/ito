"""A sanitizer runtime in the binary alone cannot prove the library was instrumented."""

import shlex
import unittest
from pathlib import Path

from compilation import check_flags

BOOST = Path("/tmp/include path").resolve()
FLAGS = (
    "c++ -DTORRENT_NO_DEPRECATE -DTORRENT_DISABLE_DHT "
    "-DTORRENT_DISABLE_MUTABLE_TORRENTS -DTORRENT_USE_I2P=0 "
    f"-fexceptions -isystem {shlex.quote(str(BOOST))}"
)


ASSERTIONS = "-DTORRENT_USE_ASSERTS=1 -DTORRENT_USE_INVARIANT_CHECKS=1"


class CompileTests(unittest.TestCase):
    def test_only_the_standalone_discovery_build_compiles_dht(self):
        discovery = FLAGS.replace("-DTORRENT_DISABLE_DHT ", "")
        check_flags(discovery, BOOST, "", cpp=True, discovery=True)
        for isolated, flags in ((False, discovery), (True, FLAGS)):
            with self.subTest(isolated=isolated), self.assertRaisesRegex(ValueError, "DHT"):
                check_flags(flags, BOOST, "", cpp=True, discovery=isolated)

    def test_an_override_cannot_switch_either_dht_abi(self):
        for isolated in (False, True):
            flags = FLAGS.replace("-DTORRENT_DISABLE_DHT ", "") if isolated else FLAGS
            for change in ("-DTORRENT_DISABLE_DHT=0", "-UTORRENT_DISABLE_DHT",
                           "-U TORRENT_DISABLE_DHT", "-D TORRENT_DISABLE_DHT=1"):
                with self.subTest(change=change, isolated=isolated), self.assertRaisesRegex(
                        ValueError, "DHT"):
                    check_flags(flags + " " + change, BOOST, "", cpp=True, discovery=isolated)

    def test_only_ito_targets_must_treat_warnings_as_errors(self):
        flags = FLAGS + " -Wall -Wextra -Wpedantic -Werror"
        check_flags(flags, BOOST, "", cpp=True, owned=True)
        with self.assertRaisesRegex(ValueError, "scoped"):
            check_flags(flags, BOOST, "", cpp=True)
        for invalid in (FLAGS, flags + " -w", flags + " -Wno-error=unused",
                        flags.replace("-Wextra", "")):
            with self.subTest(flags=invalid), self.assertRaises(ValueError):
                check_flags(invalid, BOOST, "", cpp=True, owned=True)

    def test_a_quoted_pinned_include_is_accepted_and_a_system_path_is_rejected(self):
        check_flags(FLAGS, BOOST, "", cpp=True)
        with self.assertRaisesRegex(ValueError, "pinned"):
            check_flags(FLAGS, BOOST.parent / "host", "", cpp=True)

    def test_no_extra_dependencies_or_changed_features_can_enter_the_build(self):
        for altered in (
            FLAGS + " -DTORRENT_DISABLE_LOGGING",
            FLAGS + " -DTORRENT_DISABLE_ENCRYPTION",
            FLAGS + " -DTORRENT_DISABLE_LOGGING=1",
            FLAGS + " " + ASSERTIONS,
            FLAGS + " -DTORRENT_USE_OPENSSL=1",
            FLAGS + " -DTORRENT_LINKING_SHARED",
            FLAGS + " -DTORRENT_DISABLE_EXTENSIONS",
            FLAGS.replace("-DTORRENT_NO_DEPRECATE", ""),
            FLAGS.replace("-DTORRENT_USE_I2P=0", "-DTORRENT_USE_I2P=1"),
            FLAGS + " -fno-exceptions",
        ):
            with self.subTest(altered=altered), self.assertRaises(ValueError):
                check_flags(altered, BOOST, "", cpp=True)

    def test_every_sanitized_cpp_unit_requires_assertions_and_invariant_checks(self):
        flags = FLAGS + " -fsanitize=address -fno-sanitize-recover=all "
        for altered in ("", *ASSERTIONS.split(), ASSERTIONS.replace("=1", "=0"),
                        ASSERTIONS + " -DTORRENT_USE_ASSERTS=0", ASSERTIONS + " -UTORRENT_USE_ASSERTS"):
            with self.subTest(altered=altered), self.assertRaises(ValueError):
                check_flags(flags + altered, BOOST, "address", cpp=True)

    def test_each_translation_unit_must_match_the_requested_sanitizer(self):
        for cpp in (True, False):
            for kind in ("address", "undefined"):
                valid = FLAGS + f" -fsanitize={kind} -fno-sanitize-recover=all"
                if cpp:
                    valid += " " + ASSERTIONS
                check_flags(valid, BOOST, kind, cpp=cpp)
                with self.assertRaises(ValueError):
                    check_flags(valid, BOOST, "", cpp=cpp)
                for altered in (FLAGS, valid.replace("-fno-sanitize-recover=all", ""),
                                valid + f" -fno-sanitize={kind}"):
                    with self.assertRaises(ValueError):
                        check_flags(altered, BOOST, kind, cpp=cpp)


if __name__ == "__main__":
    unittest.main()

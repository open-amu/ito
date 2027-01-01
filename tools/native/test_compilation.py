"""A sanitizer runtime in the binary alone cannot prove the library was instrumented."""

import json
import shlex
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from compilation import audit, check_flags, public_abi
from sources import BRIDGE

BOOST = Path("/tmp/include path").resolve()
BUILD = Path("/tmp/native target").resolve()
ASIO = f"-isystem {shlex.quote(str(BUILD / 'ito_asio_headers'))}"
PINNED = f"-isystem {shlex.quote(str(BOOST))}"
FLAGS = (
    "c++ -DTORRENT_NO_DEPRECATE "
    "-DTORRENT_DISABLE_MUTABLE_TORRENTS -DTORRENT_USE_I2P=0 "
    f"-fexceptions {ASIO} {PINNED}"
)


ASSERTIONS = "-DTORRENT_USE_ASSERTS=1 -DTORRENT_USE_INVARIANT_CHECKS=1"


class CompileTests(unittest.TestCase):
    def test_missing_seed_units_are_reported_only_on_hosts_that_build_the_experiment(self):
        with tempfile.TemporaryDirectory() as folder:
            build = Path(folder).resolve()
            (build / BRIDGE / "vendor/libtorrent/include").mkdir(parents=True)
            (build / "compile_commands.json").write_text("[]", encoding="utf-8")
            for platform in ("linux", "darwin", "win32"):
                with (self.subTest(platform=platform), patch("compilation.sys.platform", platform),
                      patch("compilation.ROOT", build), patch("compilation.handshake_source.verify_overlay")):
                    with self.assertRaisesRegex(ValueError, "missing native compilation units") as error:
                        audit(build, "", [])
                    missing = str(error.exception)
                    for unit in ("main.cpp", "session.cpp", "observe.cpp", "download.cpp", "disk.cpp",
                                 "disk/interface.cpp", "disk/worker.cpp", "disk/test.cpp"):
                        self.assertEqual(f"probe/seeding/{unit}" in missing, platform != "win32")

    def test_public_definitions_are_shared_even_when_upstream_has_private_options(self):
        flags = FLAGS + f" -I{shlex.quote(str(BOOST))} -DBOOST_ASIO_NO_DEPRECATED -std=c++17"
        upstream = flags + (" -DTORRENT_BUILDING_LIBRARY -DBOOST_EXCEPTION_DISABLE"
                            " -DBOOST_ASIO_HAS_STD_CHRONO -D_FILE_OFFSET_BITS=64")
        expected = public_abi(upstream, BOOST)
        self.assertEqual(public_abi(flags + " -DITO_LT_SESSION_CONNECTIONS=16", BOOST), expected)
        for change in ("-DTORRENT_ASIO_DEBUGGING", "-DBOOST_ALL_NO_LIB",
                       "-D_GLIBCXX_USE_CXX11_ABI=0"):
            with self.subTest(change=change):
                self.assertNotEqual(public_abi(flags + " " + change, BOOST), expected)
        for change in ("-DTORRENT_ABI_VERSION=2", "-UTORRENT_NO_DEPRECATE",
                       "-DTORRENT_USE_I2P=1", "-include other.hpp", "@overrides"):
            with self.subTest(change=change), self.assertRaises(ValueError):
                public_abi(flags + " " + change, BOOST)

    def test_the_pinned_headers_cannot_be_shadowed_by_an_earlier_installation(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            pinned = root / "pinned headers"
            external = root / "different headers"
            (external / "libtorrent").mkdir(parents=True)
            command = shlex.join(["c++", "-I", str(pinned)])
            public_abi(command, pinned)
            for change in ("", command, "-I" + shlex.quote(str(external))):
                with self.subTest(change=change), self.assertRaisesRegex(ValueError, "headers"):
                    public_abi((change + " " + command) if change else "c++", pinned)

    def test_every_session_uses_one_dht_enabled_abi_without_overrides(self):
        check_flags(FLAGS, BOOST, "", cpp=True, build=BUILD)
        for change in ("-DTORRENT_DISABLE_DHT", "-DTORRENT_DISABLE_DHT=0",
                       "-UTORRENT_DISABLE_DHT", "-U TORRENT_DISABLE_DHT",
                       "-D TORRENT_DISABLE_DHT=1"):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "DHT"):
                check_flags(FLAGS + " " + change, BOOST, "", cpp=True, build=BUILD)

    def test_only_ito_targets_must_treat_warnings_as_errors(self):
        flags = FLAGS + " -Wall -Wextra -Wpedantic -Werror"
        check_flags(flags, BOOST, "", cpp=True, owned=True, build=BUILD)
        with self.assertRaisesRegex(ValueError, "scoped"):
            check_flags(flags, BOOST, "", cpp=True, build=BUILD)
        for invalid in (FLAGS, flags + " -w", flags + " -Wno-error=unused",
                        flags.replace("-Wextra", "")):
            with self.subTest(flags=invalid), self.assertRaises(ValueError):
                check_flags(invalid, BOOST, "", cpp=True, owned=True, build=BUILD)

    def test_a_quoted_pinned_include_is_accepted_and_a_system_path_is_rejected(self):
        check_flags(FLAGS, BOOST, "", cpp=True, build=BUILD)
        with self.assertRaisesRegex(ValueError, "pinned"):
            check_flags(FLAGS, BOOST.parent / "host", "", cpp=True, build=BUILD)

    def test_unix_consumers_require_the_checked_socket_factory_before_boost(self):
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "boost").mkdir()
            for altered in (FLAGS.replace(ASIO, ""), FLAGS + " " + ASIO,
                            FLAGS.replace(f"{ASIO} {PINNED}", f"{PINNED} {ASIO}"),
                            FLAGS.replace("-isystem ", "-I"),
                            FLAGS + " -isystem" + shlex.quote(directory),
                            FLAGS + " -I" + shlex.quote(directory),
                            FLAGS + " -isystem " + shlex.quote(directory)):
                with self.subTest(flags=altered), self.assertRaisesRegex(ValueError, "Boost"):
                    check_flags(altered, BOOST, "", cpp=True, build=BUILD)
        for name in ("BOOST_ASIO_SEPARATE_COMPILATION", "BOOST_ASIO_DETAIL_SOCKET_OPS_IPP",
                     "SOCK_CLOEXEC", "FD_CLOEXEC", "accept4", "fcntl", "socket"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Asio"):
                check_flags(FLAGS + f" -D{name}=0", BOOST, "", cpp=True, build=BUILD)
        with self.assertRaisesRegex(ValueError, "Asio"):
            check_flags(FLAGS + " -U__linux__", BOOST, "", cpp=True, build=BUILD)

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
                check_flags(altered, BOOST, "", cpp=True, build=BUILD)

    def test_every_sanitized_cpp_unit_requires_assertions_and_invariant_checks(self):
        flags = FLAGS + " -fsanitize=address -fno-sanitize-recover=all "
        for altered in ("", *ASSERTIONS.split(), ASSERTIONS.replace("=1", "=0"),
                        ASSERTIONS + " -DTORRENT_USE_ASSERTS=0", ASSERTIONS + " -UTORRENT_USE_ASSERTS"):
            with self.subTest(altered=altered), self.assertRaises(ValueError):
                check_flags(flags + altered, BOOST, "address", cpp=True, build=BUILD)

    def test_each_translation_unit_must_match_the_requested_sanitizer(self):
        for cpp in (True, False):
            for kind in ("address", "undefined"):
                valid = FLAGS + f" -fsanitize={kind} -fno-sanitize-recover=all"
                if cpp:
                    valid += " " + ASSERTIONS
                check_flags(valid, BOOST, kind, cpp=cpp, build=BUILD)
                with self.assertRaises(ValueError):
                    check_flags(valid, BOOST, "", cpp=cpp, build=BUILD)
                for altered in (FLAGS, valid.replace("-fno-sanitize-recover=all", ""),
                                valid + f" -fno-sanitize={kind}"):
                    with self.assertRaises(ValueError):
                        check_flags(altered, BOOST, kind, cpp=cpp, build=BUILD)


class MsvcTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.directory = Path(scratch.name).resolve()
        self.boost = self.directory / "boost pin"
        self.headers = self.directory / "vendor/include"
        self.overlay = self.directory / "generated"
        self.flags = (
            r'"C:\Program Files\MSVC\cl.exe" /nologo /TP -D_WIN32_WINNT=0x0A00 '
            r'/D WINVER=0x0A00 /DNOMINMAX -DBOOST_ALL_NO_LIB /DTORRENT_NO_DEPRECATE '
            r'-DTORRENT_DISABLE_MUTABLE_TORRENTS /DTORRENT_USE_I2P=0 /I generated '
            r'/Ivendor\include /external:Iito_asio_headers /external:I"boost pin" /external:W0 '
            r'/EHsc /O2 /DNDEBUG -std:c++17 -MD /Z7 /W4 /WX /utf-8 /bigobj '
            r'/permissive- /Zc:__cplusplus /EHsc /Fo"objects dir\abi.cpp.obj" /c "cpp\abi.cpp"'
        )

    def check(self, flags, sanitizer="", *, owned=True, cpp=True):
        check_flags(flags, self.boost, sanitizer, cpp=cpp, owned=owned, build=self.directory, windows=True)

    def abi(self, flags):
        return public_abi(flags, self.headers, self.overlay, windows_dir=self.directory)

    def test_cl_paths_and_definitions_work_with_either_prefix_and_quoted_arguments(self):
        self.check(self.flags)
        upstream = self.flags.replace("/WX", "/wd4251") + (
            " /DTORRENT_BUILDING_LIBRARY -DBOOST_EXCEPTION_DISABLE -DBOOST_ASIO_HAS_STD_CHRONO")
        self.check(upstream, owned=False)
        self.assertEqual(self.abi(upstream), self.abi(self.flags))
        self.check(self.flags.replace('/external:I"boost pin"', '-I "boost pin"'))
        self.check(self.flags.replace('-MD', '/MD').replace('/I generated', '-Igenerated'))
        c = self.flags.replace('/TP', '/TC').replace('/EHsc', '').replace('/permissive- /Zc:__cplusplus', '')
        self.check(c, cpp=False)

    def test_c_and_cpp_modes_cannot_be_reversed_by_compiler_options(self):
        for cpp, option in [(True, "/TC"), (False, "/TP")]:
            with self.subTest(cpp=cpp), self.assertRaisesRegex(ValueError, "language"):
                self.check(self.flags.replace("/TP", option), cpp=cpp)

    def test_private_upstream_definitions_are_refused_on_ito_code(self):
        for name in ("TORRENT_BUILDING_LIBRARY", "BOOST_EXCEPTION_DISABLE", "BOOST_ASIO_HAS_STD_CHRONO"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "private"):
                self.check(self.flags + f" /D{name}")

    @patch("compilation.sys.platform", "win32")
    def test_every_cpp_suffix_requires_the_same_dht_configuration(self):
        bridge = self.directory / BRIDGE
        headers = bridge / "vendor/libtorrent/include"
        headers.mkdir(parents=True)
        with patch("compilation.ROOT", self.directory), patch(
            "compilation.handshake_source.verify_overlay", return_value=self.overlay
        ):
            for suffix in (".cc", ".cxx", ".CPP"):
                name = "example" + suffix
                command = self.flags.replace(r"vendor\include", f'"{headers}"').replace("abi.cpp", name)
                entry = {"directory": str(self.directory), "file": str(bridge / "cpp" / name),
                         "command": command + " /DTORRENT_DISABLE_DHT"}
                (self.directory / "compile_commands.json").write_text(json.dumps([entry]), encoding="utf-8")
                with self.subTest(suffix=suffix), self.assertRaisesRegex(ValueError, "DHT"):
                    audit(self.directory, "", [])

    def test_msvc_macro_or_header_overrides_cannot_change_one_consumers_interface(self):
        self.assertNotEqual(self.abi(self.flags), self.abi(self.flags + " /DWIN32_LEAN_AND_MEAN"))
        for invalid in (" /DTORRENT_ABI_VERSION=2", " /UWINVER", " /DWINVER=0x0601",
                        " /Igenerated", " /FIforced.h", ' @"some options"'):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                self.abi(self.flags + invalid)

    def test_overriding_sdk_runtime_instrumentation_or_ito_warnings_fails(self):
        for item in (" /WX-", " /w", " /wd4996", " /W3", " /permissive", " /Zc:__cplusplus-",
                     " /EHs-c-", " /std:c++20", " /D_DEBUG", " /D_ITERATOR_DEBUG_LEVEL=2",
                     " /MT", " -MDd", " /GL", " /Zi", " /D NOMINMAX=0", " /U NOMINMAX",
                     " /DTORRENT_DISABLE_DHT=0", " /DTORRENT_USE_OPENSSL", " /fsanitize=address"):
            with self.subTest(item=item), self.assertRaises(ValueError):
                self.check(self.flags + item)
        for item in ("-MD", "/Z7", "/W4", "/WX", "/utf-8", "/bigobj", "/permissive-",
                     "/Zc:__cplusplus", "/DNOMINMAX", "-D_WIN32_WINNT=0x0A00", "/EHsc",
                     "/D WINVER=0x0A00", '/external:I"boost pin"'):
            with self.subTest(item=item), self.assertRaises(ValueError):
                self.check(self.flags.replace(item, ""))
        with self.assertRaisesRegex(ValueError, "scoped"):
            self.check(self.flags, owned=False)
        sanitized = self.flags + " /fsanitize=address " + ASSERTIONS
        self.check(sanitized, "address")
        for invalid in (self.flags, sanitized.replace(ASSERTIONS, ""), sanitized + " /fsanitize=address"):
            with self.assertRaises(ValueError):
                self.check(invalid, "address")
        with self.assertRaises(ValueError):
            self.check(sanitized.replace("address", "undefined"), "undefined")

    def test_untrusted_search_roots_cannot_replace_boost_or_libtorrent(self):
        (self.directory / "other/boost").mkdir(parents=True)
        (self.directory / "other/libtorrent").mkdir()
        with self.assertRaisesRegex(ValueError, "Boost"):
            self.check(self.flags + " /Iother")
        with self.assertRaisesRegex(ValueError, "headers"):
            self.abi(self.flags + " -external:Iother")

    def test_only_one_checked_asio_header_precedes_the_pinned_boost_tree(self):
        overlay = "/external:Iito_asio_headers"
        boost = '/external:I"boost pin"'
        self.check(self.flags)
        for altered in (self.flags.replace(overlay, ""), self.flags + " " + overlay,
                        self.flags + " " + boost, self.flags.replace(overlay, "/Iother"),
                        self.flags.replace(overlay + " " + boost, boost + " " + overlay)):
            with self.subTest(command=altered), self.assertRaisesRegex(ValueError, "Boost"):
                self.check(altered)
        for name in ("BOOST_ASIO_DISABLE_IOCP", "BOOST_ASIO_SEPARATE_COMPILATION",
                     "BOOST_ASIO_DYN_LINK", "BOOST_ASIO_DETAIL_SOCKET_OPS_IPP",
                     "WSASocketW", "WSA_FLAG_NO_HANDLE_INHERIT"):
            with self.subTest(define=name), self.assertRaisesRegex(ValueError, "Asio"):
                self.check(self.flags + f" /D{name}=0")

    def test_only_one_recorded_source_and_one_output_inside_the_build_are_accepted(self):
        from msvc import output

        source = self.directory / "cpp/abi.cpp"
        entry = dict(directory=str(self.directory), file=str(source), command=self.flags,
                     output=r"objects dir\abi.cpp.obj")
        self.assertEqual(output(entry, source, self.directory), self.directory / entry["output"].replace("\\", "/"))
        for altered in (self.flags + " /Foother.obj", self.flags.replace("objects dir", ".."),
                        self.flags.replace("cpp\\abi.cpp", "other.cpp"), self.flags + ' "unterminated',
                        self.flags.replace("cl.exe", "clang-cl.exe"), self.flags + " second.cpp"):
            with self.subTest(command=altered), self.assertRaises(ValueError):
                output(dict(entry, command=altered), source, self.directory)
        with self.assertRaises(ValueError):
            output(dict(entry, output="different.obj"), source, self.directory)


if __name__ == "__main__":
    unittest.main()

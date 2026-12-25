"""Exercise the exact Windows Asio substitution without a Boost checkout."""

import os
from pathlib import Path
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import asio_source as asio
import windows_build


SOURCE = b"""socket_type result = ::accept(s,
socket_type new_s = call_accept(&msghdr::msg_namelen, s, addr, addrlen);
socket_ops::accept(s, addr, addrlen, ec)
socket_ops::accept(s, addr, addrlen, ec)
socket_type socket(int af, int type, int protocol,
    boost::system::error_code& ec)
{
#if defined(BOOST_ASIO_WINDOWS) || defined(__CYGWIN__)
  socket_type s = ::WSASocketW(af, type, protocol, 0, 0, WSA_FLAG_OVERLAPPED);
  get_last_error(ec, s == invalid_socket);
  if (s == invalid_socket)
    return s;
"""
IOCP = b"""socket_holder sock(socket_ops::socket(family, type, protocol, ec));
new_socket.reset(socket_ops::socket(family, type, protocol, ec));
::AcceptEx(impl.socket_, new_socket.get(), output_buffer,
new_socket.reset(socket_ops::socket(family, type, protocol, ec));
::AcceptEx(s, new_socket.get(), output_buffer,
"""


class AsioSourceTests(unittest.TestCase):
    def test_only_the_socket_factory_changes_and_creation_errors_still_return(self):
        expected = SOURCE.replace(b"WSA_FLAG_OVERLAPPED",
                                  b"WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT")
        self.assertEqual(asio.private_sockets(SOURCE, IOCP), expected)
        for changed in (SOURCE + b"::WSASocketA(", SOURCE + b"WSA_FLAG_NO_HANDLE_INHERIT",
                        SOURCE.replace(b"BOOST_ASIO_WINDOWS", b"OTHER_PLATFORM"),
                        SOURCE.replace(b"return s;", b"return fallback();"),
                        SOURCE.replace(b"::accept(s,", b"::WSAAccept(s,"), SOURCE * 2):
            with self.subTest(source=changed), self.assertRaises(ValueError):
                asio.private_sockets(changed, IOCP)

    def test_open_and_both_iocp_accept_paths_require_the_same_preallocated_socket(self):
        for line in IOCP.splitlines():
            with self.subTest(site=line), self.assertRaisesRegex(ValueError, "IOCP"):
                asio.private_sockets(SOURCE, IOCP.replace(line, b"other()", 1))
        for changed in (IOCP + b"::AcceptEx(", IOCP + b"socket_ops::socket()", IOCP + b"::WSASocketW(",
                        b"\n".join(reversed(IOCP.splitlines()))):
            with self.assertRaisesRegex(ValueError, "IOCP"):
                asio.private_sockets(SOURCE, changed)


class AsioOverlayTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.build = Path(scratch.name).resolve()
        self.boost = self.build / "pinned"
        (self.boost / asio.HEADER).parent.mkdir(parents=True)
        (self.boost / asio.HEADER).write_bytes(SOURCE)
        (self.boost / asio.IOCP).write_bytes(IOCP)
        self.root = self.build / asio.OVERLAY
        self.output = self.root / asio.HEADER
        asio.generate(self.build, self.boost)

    def test_regeneration_keeps_the_pinned_tree_intact_and_rejects_copy_drift(self):
        before = self.output.stat().st_mtime_ns
        asio.generate(self.build, self.boost)
        self.assertEqual(self.output.stat().st_mtime_ns, before)
        self.assertEqual((self.boost / asio.HEADER).read_bytes(), SOURCE)
        for body in (SOURCE, self.output.read_bytes() + b"extra"):
            self.output.write_bytes(body)
            with self.assertRaisesRegex(ValueError, "socket factory"):
                asio.verify_overlay(self.build, self.boost)
        asio.generate(self.build, self.boost)
        (self.boost / asio.IOCP).write_bytes(IOCP * 2)
        with self.assertRaisesRegex(ValueError, "IOCP"):
            asio.verify_overlay(self.build, self.boost)

    def test_unrelated_headers_and_matching_file_aliases_block_use_and_replacement(self):
        for directory in (self.root, self.root / "boost", self.output.parent):
            extra = directory / "untrusted.hpp"
            extra.touch()
            for operation in (asio.generate, asio.verify_overlay):
                with self.assertRaisesRegex(ValueError, "contents"):
                    operation(self.build, self.boost)
            extra.unlink()
        os.link(self.output, self.build / "alias")
        for operation in (asio.generate, asio.verify_overlay):
            with self.assertRaisesRegex(ValueError, "link"):
                operation(self.build, self.boost)

    def test_a_directory_reparse_point_cannot_redirect_generation_or_audit(self):
        original = Path.lstat

        def metadata(path):
            if path == self.root / "boost/asio":
                return SimpleNamespace(st_mode=stat.S_IFDIR,
                                       st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT)
            return original(path)

        with patch.object(Path, "lstat", metadata):
            for operation in (asio.generate, asio.verify_overlay):
                with self.assertRaisesRegex(ValueError, "link"):
                    operation(self.build, self.boost)

    def test_every_actual_asio_dependency_uses_the_expected_header_in_both_builds(self):
        targets = ("CMakeFiles/ito_lt.dir/cpp/session/network.cpp.obj",
                   "vendor/libtorrent/CMakeFiles/torrent-rasterbar.dir/__/__/ito_session_impl.cpp.obj",
                   "probe/CMakeFiles/probe_seed.dir/fixture/seed.cpp.obj",
                   "tests/native/CMakeFiles/ito_lt_transport.dir/transport.cpp.obj")
        header = self.boost / "boost/asio/detail/socket_ops.hpp"
        dependency = f"    {self.output}\n    {header}\n    {self.boost / asio.IOCP}"
        report = "\n\n".join(f"{target}: #deps 3, deps mtime 30 (VALID)\n{dependency}"
                             for target in targets)
        with patch("windows_build.CACHE", self.build), patch(
                "windows_build.load", return_value={"boost": {"directory": self.boost.name}}), patch(
                "windows_build.subprocess.check_output", return_value=report) as inspect:
            for probes in (False, True):
                inspect.return_value = report
                windows_build.check_asio(self.build, probes=probes)
                for altered in ("", report.replace("VALID", "STALE"),
                                report.replace(str(self.output), str(self.boost / asio.HEADER)),
                                report.replace(dependency, f"    {header}"),
                                report.replace(str(self.boost / asio.IOCP), "other.ipp"),
                                report + "\n\n" + ("probe/" if probes else "")
                                + "extra.obj: #deps 1, deps mtime 10 (VALID)\n    untrusted/socket_ops.ipp"):
                    inspect.return_value = altered
                    with self.assertRaisesRegex(ValueError, "Asio"):
                        windows_build.check_asio(self.build, probes=probes)

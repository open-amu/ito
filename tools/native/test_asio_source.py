"""Exercise the exact Asio substitutions without a Boost checkout."""

import json
import os
from pathlib import Path
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import asio_source as asio
import windows_build


ACCEPT = b"""  socket_type result = ::accept(s,
      static_cast<socket_addr_type*>(addr),
      addrlen ? &tmp_addrlen : 0);"""
SOURCE = ACCEPT + b"""
socket_type new_s = call_accept(&msghdr::msg_namelen, s, addr, addrlen);
  get_last_error(ec, new_s == invalid_socket);
  if (new_s == invalid_socket)
    return new_s;

#if defined(__MACH__) && defined(__APPLE__) || defined(__FreeBSD__)
  int optval = 1;
  int result = ::setsockopt(new_s, SOL_SOCKET,
      SO_NOSIGPIPE, &optval, sizeof(optval));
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
#elif defined(__MACH__) && defined(__APPLE__) || defined(__FreeBSD__)
  socket_type s = ::socket(af, type, protocol);
  get_last_error(ec, s == invalid_socket);
  if (s == invalid_socket)
    return s;

  int optval = 1;
  int result = ::setsockopt(s, SOL_SOCKET,
      SO_NOSIGPIPE, &optval, sizeof(optval));
#else
  int s = ::socket(af, type, protocol);
  get_last_error(ec, s < 0);
  return s;
#endif
"""
IOCP = b"""socket_holder sock(socket_ops::socket(family, type, protocol, ec));
new_socket.reset(socket_ops::socket(family, type, protocol, ec));
::AcceptEx(impl.socket_, new_socket.get(), output_buffer,
new_socket.reset(socket_ops::socket(family, type, protocol, ec));
::AcceptEx(s, new_socket.get(), output_buffer,
"""


class AsioSourceTests(unittest.TestCase):
    def test_only_the_socket_factory_changes_and_creation_errors_still_return(self):
        body = asio.private_sockets(SOURCE, IOCP)
        # Remove the two Linux branches and the two Darwin guards. The
        # existing Windows projection and every other byte must survive.
        for _ in range(2):
            prefix, branch = body.split(b"#if defined(__linux__)\n", 1)
            linux, rest = branch.split(b"\n#else\n", 1)
            self.assertIn(b"SOCK_CLOEXEC", linux)
            previous, suffix = rest.split(b"\n#endif", 1)
            body = prefix + previous + suffix
        for _ in range(2):
            prefix, mark = body.split(b"  int const flags = ::fcntl(", 1)
            body = prefix + mark.split(b"  }\n", 1)[1]
        expected = SOURCE.replace(b"WSA_FLAG_OVERLAPPED",
                                  b"WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT")
        self.assertEqual(body, expected)
        for changed in (SOURCE + b"::WSASocketA(", SOURCE + b"WSA_FLAG_NO_HANDLE_INHERIT",
                        SOURCE.replace(b"BOOST_ASIO_WINDOWS", b"OTHER_PLATFORM"),
                        SOURCE.replace(b"return s;", b"return fallback();"),
                        SOURCE.replace(b"::accept(s,", b"::WSAAccept(s,"), SOURCE * 2):
            with self.subTest(source=changed), self.assertRaises(ValueError):
                asio.private_sockets(changed, IOCP)

    def test_linux_creates_and_accepts_with_close_on_exec_in_the_same_syscall(self):
        body = asio.private_sockets(SOURCE, IOCP)
        self.assertIn(b"::socket(af, type | SOCK_CLOEXEC, protocol);", body)
        self.assertIn(b"::accept4(s,\n      static_cast<socket_addr_type*>(addr),\n"
                      b"      addrlen ? &tmp_addrlen : 0, SOCK_CLOEXEC);", body)
        self.assertEqual(body.count(b"SOCK_CLOEXEC"), 2)
        self.assertEqual(body.count(ACCEPT), 1)
        self.assertIn(b"get_last_error(ec, s < 0);\n  return s;", body)

    def test_darwin_marks_both_sockets_before_sigpipe_setup_and_closes_on_error(self):
        body = asio.private_sockets(SOURCE, IOCP)
        for name in (b"s", b"new_s"):
            with self.subTest(socket=name):
                site = body.index(b"::fcntl(" + name + b", F_GETFD")
                end = body.index(b"::setsockopt(" + name + b", SOL_SOCKET,\n      SO_NOSIGPIPE")
                check = body[site:end]
                self.assertIn(b"::fcntl(" + name + b", F_SETFD, flags | FD_CLOEXEC)", check)
                self.assertIn(b"get_last_error(ec, true);\n    ::close(" + name + b");\n"
                              b"    return invalid_socket;", check)

    def test_changed_or_ambiguous_posix_calls_block_generation(self):
        for change in (SOURCE + ACCEPT, SOURCE + b"::accept4(", SOURCE + b"::socket(",
                       SOURCE.replace(b"tmp_addrlen : 0", b"tmp_addrlen : null"),
                       SOURCE.replace(b"SO_NOSIGPIPE", b"other"),
                       SOURCE.replace(b"socket(af, type,", b"socket(af, flags,")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                asio.private_sockets(change, IOCP)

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
        self.boost = self.build / "pinned boost"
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

    def test_make_checks_only_the_current_targets_and_the_actual_header_pair(self):
        from asio_build import check_make

        targets = ((".", "network.cpp"), ("vendor/libtorrent", "ito_session_impl.cpp"),
                   ("probe", "seed.cpp"), ("tests/native", "transport.cpp"),
                   ("probe/playback", "optional.cpp"))
        commands = []
        for directory, source in targets:
            root = self.build / directory
            root.mkdir(parents=True, exist_ok=True)
            commands.append(dict(directory=str(root), file=source, command=f"c++ -o {source}.o -c {source}"))
        (self.build / "compile_commands.json").write_text(json.dumps(commands), encoding="utf-8")
        (self.build / "stale.o.d").write_text("unrelated/socket_ops.ipp")
        def make_path(path):
            return path.as_posix().replace(" ", "\\ ")

        header = make_path(self.boost / "boost/asio/detail/socket_ops.hpp")
        factory = make_path(self.output)
        dependency = f"target: unrelated\\ file.hpp {header} \\\n  {factory}\n"
        for probes in (False, True):
            for directory, name in (targets[2:4] if probes else targets[:2]):
                record = self.build / directory / (name + ".o.d")
                record.write_text(dependency, encoding="utf-8")
            check_make(self.build, self.boost, probes=probes)
            for altered in ("", header, factory, dependency + " stray/socket_ops.ipp",
                            dependency.replace(factory, make_path(self.boost / asio.HEADER))):
                record.write_text(altered, encoding="utf-8")
                with self.subTest(dependency=altered), self.assertRaisesRegex(ValueError, "Asio"):
                    check_make(self.build, self.boost, probes=probes)

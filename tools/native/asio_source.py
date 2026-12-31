"""A child process must not keep a retired Asio route open across exec."""

from pathlib import Path
import stat
import sys

from sources import CACHE, load, require


OVERLAY = "ito_asio_headers"
HEADER = Path("boost/asio/detail/impl/socket_ops.ipp")
IOCP = HEADER.with_name("win_iocp_socket_service_base.ipp")


def private_sockets(source: bytes, iocp: bytes) -> bytes:
    # Both initial and restarted AcceptEx calls need a private socket
    # before the operation can be handed to Winsock.
    factory = b"socket_ops::socket(family, type, protocol, ec)"
    allocate = b"new_socket.reset(" + factory + b");"
    first = b"::AcceptEx(impl.socket_, new_socket.get(), output_buffer,"
    retry = b"::AcceptEx(s, new_socket.get(), output_buffer,"
    require(iocp.count(factory) == iocp.count(b"socket_ops::socket(") == 3
            and b"WSASocket" not in iocp
            and iocp.count(b"socket_holder sock(" + factory + b");") == 1
            and iocp.count(allocate) == iocp.count(b"::AcceptEx(") == 2
            and iocp.count(first) == iocp.count(retry) == 1
            and iocp.index(allocate) < iocp.index(first) < iocp.rindex(allocate) < iocp.index(retry),
            "unexpected Asio IOCP socket allocation")
    # Synchronous accept inherits the listener's non-inheritable setting.
    require(source.count(b"socket_type result = ::accept(s,") == 1
            and source.count(b"socket_type new_s = call_accept(&msghdr::msg_namelen, s, addr, addrlen);") == 1
            and source.count(b"socket_ops::accept(s, addr, addrlen, ec)") == 2,
            "unexpected synchronous Asio accept")
    create = b"""socket_type socket(int af, int type, int protocol,
    boost::system::error_code& ec)
{
#if defined(BOOST_ASIO_WINDOWS) || defined(__CYGWIN__)
  socket_type s = ::WSASocketW(af, type, protocol, 0, 0, WSA_FLAG_OVERLAPPED);
  get_last_error(ec, s == invalid_socket);
  if (s == invalid_socket)
    return s;"""
    require(source.count(create) == source.count(b"WSASocket") == source.count(b"WSA_FLAG_OVERLAPPED") == 1
            and b"WSA_FLAG_NO_HANDLE_INHERIT" not in source,
            "unexpected Asio socket factory")
    source = source.replace(create, create.replace(
        b"WSA_FLAG_OVERLAPPED", b"WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT"))
    return _posix(source)


def _posix(source: bytes) -> bytes:
    # The Linux kernel does not copy FD_CLOEXEC from the listening socket.
    # Ask for it at both allocation sites, including on Android. Never retry
    # a failed atomic allocation with the unprotected call.
    accept = b"""  socket_type result = ::accept(s,
      static_cast<socket_addr_type*>(addr),
      addrlen ? &tmp_addrlen : 0);"""
    create = b"""  int s = ::socket(af, type, protocol);
  get_last_error(ec, s < 0);
  return s;"""
    require(source.count(accept) == 1 and source.count(b"::accept(") == 3
            and source.count(create) == 1 and source.count(b"::socket(") == 2
            and b"::accept4(" not in source and b"CLOEXEC" not in source,
            "unexpected POSIX Asio socket allocation")
    for call, atomic in (
        (accept, accept.replace(b"::accept(", b"::accept4(").replace(b": 0);", b": 0, SOCK_CLOEXEC);")),
        (create, create.replace(b"type, protocol", b"type | SOCK_CLOEXEC, protocol")),
    ):
        source = source.replace(call, b"#if defined(__linux__)\n" + atomic + b"\n#else\n" + call + b"\n#endif")

    # Darwin has neither SOCK_CLOEXEC nor accept4. Mark each descriptor
    # before Asio can publish it. A concurrent fork before fcntl can still
    # inherit the descriptor on this platform.
    apple = b"defined(__MACH__) && defined(__APPLE__) || defined(__FreeBSD__)"
    start = {
        b"new_s": b"  if (new_s == invalid_socket)\n    return new_s;\n\n#if " + apple,
        b"s": b"#elif " + apple + b"""
  socket_type s = ::socket(af, type, protocol);
  get_last_error(ec, s == invalid_socket);
  if (s == invalid_socket)
    return s;
""",
    }
    for fd, anchor in start.items():
        sigpipe = b"""  int optval = 1;
  int result = ::setsockopt(%s, SOL_SOCKET,
      SO_NOSIGPIPE, &optval, sizeof(optval));""" % fd
        mark = b"""  int const flags = ::fcntl(%s, F_GETFD, 0);
  if (flags < 0 || ::fcntl(%s, F_SETFD, flags | FD_CLOEXEC) < 0)
  {
    get_last_error(ec, true);
    ::close(%s);
    return invalid_socket;
  }
""" % (fd, fd, fd)
        require(source.count(anchor + b"\n" + sigpipe) == source.count(sigpipe) == 1,
                "unexpected Darwin Asio socket setup")
        source = source.replace(sigpipe, mark + sigpipe)
    return source


def _regular(path: Path, directory: bool) -> None:
    metadata = path.lstat()
    ordinary = (stat.S_ISDIR(metadata.st_mode) if directory
                else stat.S_ISREG(metadata.st_mode) and metadata.st_nlink == 1)
    require(ordinary and not getattr(metadata, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT,
            "unexpected Asio header link or file type")


def _expected(boost: Path) -> bytes:
    _regular(boost / HEADER, False)
    _regular(boost / IOCP, False)
    return private_sockets((boost / HEADER).read_bytes(), (boost / IOCP).read_bytes())


def _output(build: Path, create: bool) -> Path:
    # This include root has precedence over the whole Boost distribution.
    # A second header, even in another subtree, would bypass source checks.
    current = build / OVERLAY
    for name in HEADER.parts:
        if create:
            current.mkdir(exist_ok=True)
        _regular(current, True)
        entries = {child.name for child in current.iterdir()}
        require(entries == {name} or (create and not entries), "unexpected Asio overlay contents")
        current /= name
    if entries:
        _regular(current, False)
    return current


def verify_overlay(build: Path, boost: Path) -> None:
    require(_output(build, False).read_bytes() == _expected(boost), "modified Asio socket factory")


def generate(build: Path, boost: Path) -> None:
    body = _expected(boost)
    output = _output(build, True)
    if not output.exists() or output.read_bytes() != body:
        temporary = output.with_suffix(".new")
        with temporary.open("xb") as stream:
            stream.write(body)
        temporary.replace(output)
    verify_overlay(build, boost)


if __name__ == "__main__":
    generate(Path(sys.argv[1]), CACHE / load()["boost"]["directory"])

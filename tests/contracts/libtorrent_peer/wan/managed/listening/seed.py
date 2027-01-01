"""Drive the embedded inbound seed on the isolated managed profile link."""

signal.alarm(30)
mode, port = sys.argv[1], int(sys.argv[2])
V4 = ("11.0.0.1", "12.0.0.1")
if (not __debug__ or os.environ.get("ITO_ISOLATED_WAN") != "1"
        or "ITO_WAN_NETEM" in os.environ
        or mode not in {"tcp4", "utp4", "private4", "outgoing"}
        or not 1024 <= port <= 65535
        or [name for _, name in socket.if_nameindex()] != ["lo"]):
    raise SystemExit("isolated managed fixture required")
for address in V4:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind((address, 0))

if mode == "outgoing":
    # No route other than the advertised TCP candidate supplies a block.
    with socket.create_server((V4[1], 0)) as listener:
        listener.settimeout(10)
        sys.stdout.buffer.write(listener.getsockname()[1].to_bytes(2, "big"))
        sys.stdout.buffer.flush()
        stream, _ = listener.accept()
        stream.settimeout(10)
    seed(stream, False, range(16))
else:
    if mode == "private4":
        HASH = bytes.fromhex("3f04505adca01d654febeae2a46dffc4cf1ab325")
    # Keep one writer running while the managed grant is withdrawn.
    seed(connect(mode, port, 0), True, range(4 if mode == "tcp4" else 16))

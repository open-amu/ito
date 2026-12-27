"""A short, untimed boundary fixture verifies each route and the seed's digest."""

import hashlib
import subprocess
import sys
import tempfile
from contextlib import ExitStack, contextmanager
from pathlib import Path

SIZE = (1 << 24) + 17
HASH = "5f18594a2e21a00e63ea6c3c2023f648f97664cb74ec803c1a3b3f8d1d7668d7"


def check(condition):
    if not condition:
        raise ValueError("unexpected transfer result")


def observe(process):
    reply = process.stdout.readline(256)
    check(reply.endswith("\n"))
    return reply.strip().split()


@contextmanager
def participant(command, role, directory, *args):
    directory.mkdir()
    with subprocess.Popen(command(role, *args), cwd=directory, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True) as process:
        try:
            yield process
            print("retire", file=process.stdin, flush=True)
            check(observe(process) == ["retired"])
            print("exit", file=process.stdin, flush=True)
            check(process.wait(timeout=10) == 0)
        finally:
            if process.poll() is None:
                process.kill()


def check_only_complete_memory_receivers_report_arrivals(executable, root):
    result = subprocess.run([executable, "receiver-check"], cwd=root, stdout=subprocess.PIPE, text=True)
    check(result.returncode == 0 and not list(root.iterdir()))
    lines = result.stdout.splitlines()
    check(len(lines) == 1)
    fields = lines[0].split()
    check(len(fields) == 16 and fields[0] == "arrival")
    blocks, elapsed, changes, between, median, tail, longest, *windows = map(int, fields[1:])
    check(blocks == 4096 and changes == 63 and 0 <= between <= elapsed)
    check(0 <= median <= tail <= longest <= elapsed)
    check(min(windows) >= 0 and sum(windows) == elapsed)


def check_limited_peers_start_without_waiting_for_the_limiter(executable, root):
    result = subprocess.run([executable, "startup-check"], cwd=root, stdout=subprocess.PIPE, text=True)
    check(result.returncode == 0 and not result.stdout and not list(root.iterdir()))


def check_checkpoint_source_accepts_only_its_ordered_files(executable, root, count, size):
    # Exercise source admission without generating GiB of data. No payload is
    # requested, so the v1 hash list needs only the exact encoded length.
    metainfo = root / "sample.torrent"
    total = count * size
    width = 1 << 20

    def command(role, *args):
        return [executable, "window", role, str(width), str(total), *args]

    def entry(slot, length=size, flags=""):
        return f"d{flags}6:lengthi{length}e4:pathl8:{1000 + slot}.binee"

    def write(files):
        hashes = "p" * (20 * (total // width))
        metainfo.write_text(f"d4:infod5:filesl{''.join(files)}e4:name6:sample"
                            f"12:piece lengthi{width}e6:pieces{len(hashes)}:{hashes}ee", encoding="ascii")

    def reject(directory, role, *args):
        result = subprocess.run(command(role, *args), cwd=directory, input=b"",
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10)
        check(result.returncode == 1 and not result.stdout and not list(directory.iterdir()))

    files = [entry(slot) for slot in range(count)]
    write(files)
    empty = root / "source"
    with participant(command, "source", empty, metainfo, "1", str(count)) as peer:
        label, port, magnet = observe(peer)
        check(label == "source" and not list(empty.iterdir()))
        # Even a magnet from an admitted source cannot turn the regular
        # single-file receiver into a multi-file benchmark.
        meter = root / "meter"
        meter.mkdir()
        reject(meter, "meter", magnet, "1", port)
    reject(empty, "source", metainfo, "1")
    for invalid in ("1", "3", "257", f"{count}x"):
        reject(empty, "source", metainfo, "1", invalid)
    for pair in ([files[1], files[0]], [entry(0, size - 1), entry(1, size + 1)],
                 [entry(0, flags="4:attr1:p"), files[1]]):
        write(pair + files[2:])
        reject(empty, "source", metainfo, "1", str(count))
    output = root / "short.torrent"
    result = subprocess.run([executable, "window", "fixture", str(width), str(SIZE), output, str(count)],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10)
    check(result.returncode == 1 and not output.exists())


def check_layout(executable, root, width, count):
    def command(role, *args):
        return [executable, "window", role, str(width), str(SIZE), *args]

    metainfo = root / "sample.torrent"
    check(subprocess.check_output(command("fixture", metainfo), text=True).strip() == HASH)
    with ExitStack() as sources:
        ports, topics = [], set()
        for index in range(count):
            directory = root / f"source{index}"
            peer = sources.enter_context(participant(command, "source", directory, metainfo, "1"))
            label, port, topic = observe(peer)
            check(label == "source" and not list(directory.iterdir()))
            ports.append(port)
            topics.add(topic)
        check(len(set(ports)) == count and len(topics) == 1)
        magnet = topics.pop()
        for role in ("bare", "seed-candidate", "ceiling", "meter", "verify"):
            directory = root / role
            with participant(command, role, directory, magnet, "1", *ports) as peer:
                label, _, connected = observe(peer)
                check(label == "ready" and int(connected) == count)
                if role == "seed-candidate":
                    # The extra route only checks setup. Do not download another fixture.
                    print("limits", file=peer.stdin, flush=True)
                    check(observe(peer) == ["limits", str(512 << 20), str(1 << 30)])
                    continue
                print("sample", file=peer.stdin, flush=True)
                check(observe(peer) == ["sample", "0", "0", "0", str(count)])
                print("go\ncomplete", file=peer.stdin, flush=True)
                label, received, uploaded, _, _ = observe(peer)
                # A raw wire meter includes duplicate endgame transfers.
                check(label == "sample" and uploaded == "0")
                check(int(received) >= SIZE if role == "ceiling" else int(received) == SIZE)
            if role in ("bare", "verify"):
                check(hashlib.sha256((directory / "sample.bin").read_bytes()).hexdigest() == HASH)
            else:
                check(not list(directory.iterdir()))
    for index in range(count):
        check(not list((root / f"source{index}").iterdir()))


if __name__ == "__main__":
    executable = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as directory:
        check_only_complete_memory_receivers_report_arrivals(executable, Path(directory))
        check_limited_peers_start_without_waiting_for_the_limiter(executable, Path(directory))
    for count, size in ((4, 1 << 30), (256, 7 << 20)):
        with tempfile.TemporaryDirectory() as directory:
            check_checkpoint_source_accepts_only_its_ordered_files(executable, Path(directory), count, size)
    for width, sources in ((1 << 20, 1), (4 << 20, 4)):
        with tempfile.TemporaryDirectory() as directory:
            check_layout(executable, Path(directory), width, sources)

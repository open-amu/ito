"""Measure a fresh live transfer, never a playback of already complete media."""

from pathlib import Path
import shutil

from ..child import peer
from ..playback.evidence import (COUNTERS, INTERVALS, READBACK, collect, playback_counts,
                                 readback_counts, record, stream_record)
from ..playback.layout import LENGTH, MEDIA, META, source, verify
from .linux import Window
from .scenario import require

ARRAYS = {"tickets_ns", "tails_ns", "starts_ns", "seeks_ns"}
SHARED = ARRAYS | {
    "first_ns", "seek_ns", "elapsed_ns", "stall_ns", "wrong_bytes", "stale_wakeups",
    "sample_bytes", "piece_bytes", "network_bytes", "sent_bytes", "held_mask",
    "cpu_ns", "source_cpu_ns", "logical_writes", "disk_writes", "total_cpu_ns",
    "exiting_cpu_ns", "peak_rss_bytes", "media_digest", "metainfo_digest",
}
MANAGED = (set(COUNTERS + READBACK + INTERVALS) - {"elapsed_ns"}) | {"bytes_after_revoke"}
FIELDS = SHARED | MANAGED


def sample(programs, request, configure):
    """The selector barrier separates discovery from the first read deadline."""
    root = Path.cwd()
    require(shutil.disk_usage(root).free >= 4 * LENGTH)
    width = request.piece_bytes
    sender, reader = root / "source", root / "reader"
    native = programs / "probe_playback"
    metadata = META[width, request.playback]
    window = Window(request)
    with peer(sender, native, "stream-source", str(width), request.playback) as seed:
        port, topic = source(seed.read(), request.playback)
        verify(sender / "sample.torrent", metadata, 1 << 20)
        verify(sender / "sample.bin", MEDIA)
        configure([int(port)])
        args = [native, "stream", str(width), port, topic, "1"]
        if request.mode == "managed":
            args = [programs / "network_playback", "baseline", str(width), port, topic, "stream"]
        with peer(reader, *args) as player:
            require(player.read() == "selected")
            pid = player.child.pid
            window.identify(pid)
            window.snapshot(pid)
            player.send()
            require(player.read(100) == "measured")
            window.snapshot(pid)
            player.send()
            received, held = stream_record(player.read(), width)
            data = collect(player.read, width, request.playback, request.mode, 4096, 1)
            window.exiting_cpu(pid)
            player.send()
            player.finish(window.reap, "candidate")
        seed.send("finish")
        sent, = record(seed.read(), "sent", 1)
        seed.finish(window.reap, "source")
    return dict(data, **window.results(), piece_bytes=width, network_bytes=received,
                held_mask=held, sent_bytes=sent, media_digest=list(bytes.fromhex(MEDIA)),
                metainfo_digest=list(bytes.fromhex(metadata)))


def validate(data, request, link, numeric, array):
    """Recompute stalls and reject any cached start, broken proof or partial pair."""
    managed = request.mode == "managed"
    require(data.keys() == link | (FIELDS if managed else SHARED))
    arrays = ARRAYS | {"media_digest", "metainfo_digest"}
    if managed:
        arrays.update(INTERVALS)
        for name in INTERVALS:
            array(data[name], 4)
    require(all(numeric(value) for key, value in data.items() if key not in arrays | link))
    for name in ARRAYS:
        array(data[name], 5 if name in ("tickets_ns", "tails_ns") else 1)
    width = request.piece_bytes
    for name, value in (("media_digest", MEDIA), ("metainfo_digest", META[width, request.playback])):
        array(data[name], 32)
        require(data[name] == list(bytes.fromhex(value)))
    require(data["piece_bytes"] == width and data["sample_bytes"] == 5 * 4096)
    require(4 * width <= data["network_bytes"] <= data["sent_bytes"] <= LENGTH)
    require(data["held_mask"] < 16 and data["held_mask"] & 1 == 0)
    require(data["wrong_bytes"] == data["stale_wakeups"] == 0)
    require(data["peak_rss_bytes"] > 0 and data["total_cpu_ns"] > 0)
    tickets = data["tickets_ns"]
    require(tickets == data["tails_ns"] and 0 < min(tickets) <= max(tickets) <= 20 * 10**9)
    require(tickets[:1] == data["starts_ns"] == [data["first_ns"]])
    require(tickets[1:2] == data["seeks_ns"] == [data["seek_ns"]])
    stalls = tickets[0] + tickets[1] + max(tickets[2:4]) + tickets[4]
    require(data["stall_ns"] == stalls <= data["elapsed_ns"])
    if managed:
        require(data["bytes_after_revoke"] == 0)
        playback_counts(data, request.playback, width, None, 1)
        readback_counts(data, width, None, 1)
    return data

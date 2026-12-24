"""Offline protocol tests do not launch a peer, touch a real volume or purge pages."""

from pathlib import Path
import tempfile
import unittest

from bench.network.playback.baseline import FIELDS, trial
from bench.network.playback.evidence import collect, record, stream_record
from bench.network.playback.layout import LENGTH, META, MIB, source, verify


def playback(terminal):
    rows = [f"ticket {step} 10 10 10 4096" for step in range(5)]
    if terminal.startswith("managed "):
        rows.extend(["readback 0 1 2", "readback 1 1 3", "readback 2 2 2", "readback 3 3 1"])
        terminal += " 7 8"
    return [*rows, terminal, "closed"]


def collect_rows(rows, width=MIB, protocol="v1", mode="managed", chunk=65536):
    return collect(iter(rows).__next__, width, protocol, mode, chunk, 1)


class PlaybackBaseline(unittest.TestCase):
    def test_only_the_requested_topic_family_can_be_received_from_the_local_source(self):
        v1 = "xt=urn:btih:" + "a" * 40
        v2 = "xt=urn:btmh:1220" + "b" * 64
        for protocol, raw in (("v1", v1), ("v2", v2), ("hybrid", v1 + "&" + v2)):
            topic = "magnet:?" + raw
            self.assertEqual(source("source 65535 " + topic, protocol), ("65535", topic))
            for invalid in ("source 0 " + topic, "source 65536 " + topic,
                            "source 1 " + topic + "&tr=bad", "source 1 " + topic[:-1]):
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    source(invalid, protocol)

    def test_live_stream_requires_a_missing_first_piece_but_keeps_later_prefetch(self):
        for width in (16384, MIB, 4 * MIB):
            for bound in (4 * width, LENGTH):
                for mask in range(0, 16, 2):
                    self.assertEqual(stream_record(f"stream {bound} {mask}", width), (bound, mask))
            for value in (f"{4 * width - 1} 0", f"{LENGTH + 1} 0", f"{LENGTH} 1",
                          f"{LENGTH} 16", f"{LENGTH} 0 hidden"):
                with self.assertRaises(ValueError):
                    stream_record("stream " + value, width)

    def test_all_nine_torrent_layouts_have_independent_digests(self):
        self.assertEqual(len(set(META.values())), 9)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "sample.torrent"
            path.write_bytes(b"wrong")
            for width in (16384, MIB, 4 * MIB):
                for protocol in ("v1", "v2", "hybrid"):
                    with self.assertRaises(ValueError):
                        verify(path, META[width, protocol])

    def test_invalid_windows_and_extra_rounds_fail_before_opening_a_peer(self):
        for mode, chunk, rounds in (("chunk", 65535, 1), ("window", 262145, 1),
                                    ("window", 65536, 2), ("managed", 65536, 1001),
                                    ("bare", 65536, 0), ("fallback", 131072, 1)):
            with self.subTest(mode=mode, rounds=rounds), self.assertRaises(ValueError):
                trial(Path(), MIB, "v1", mode, chunk, rounds,
                      observe=None, reap=None, prepare=None)

    def test_two_readers_share_one_wall_clock_interval_and_keep_both_ticket_delays(self):
        data = collect_rows(playback("bare 40"), mode="bare")
        self.assertEqual(data["stall_ns"], 40)
        self.assertEqual(data["tickets_ns"], [10] * 5)
        self.assertNotIn("v1_hashes", data)
        self.assertNotIn("release_ns", data)
        self.assertNotIn("collections", data)
        self.assertLessEqual(data.keys(), FIELDS)

    def test_release_and_same_piece_retirement_are_observed_separately(self):
        data = collect_rows(playback(f"managed 60 7 384 {6*MIB} 5 0 0 1 3"))
        self.assertEqual((data["release_ns"], data["drain_ns"]), (7, 3))
        self.assertEqual(data["bytes_after_revoke"], 0)
        self.assertEqual((data["v1_hashes"], data["read_requests"]), (5, 384))
        self.assertEqual((data["starts_ns"], data["seeks_ns"]), ([10], [10]))
        self.assertLessEqual(data.keys(), FIELDS)

    def test_concurrent_tickets_count_one_readback_interval_and_keep_both_collections(self):
        rows = playback(f"managed 60 7 6 {6*MIB} 5 0 0 1 3")
        data = collect_rows(rows)
        self.assertEqual((data["inspections"], data["collections"]), (7, 8))
        self.assertEqual(data["window_inspections"], [1, 1, 2, 3])
        self.assertEqual(data["window_collections"], [2, 3, 2, 1])
        with self.assertRaises(ValueError):
            collect_rows(rows[:5] + [rows[6], rows[5]] + rows[7:])
        for index, bad in ((5, "readback 0 2 2"), (6, "readback 1 1 1"),
                           (8, "readback 3"), (9, rows[9][:-4])):
            with self.subTest(index=index), self.assertRaises(ValueError):
                collect_rows(rows[:index] + [bad] + rows[index+1:])
        rows[6:8] = ["readback 1 1 4", "readback 2 2 1"]
        with self.assertRaises(ValueError):
            collect_rows(rows)

    def test_an_old_binary_can_only_omit_readbacks_when_announced_before_playback(self):
        rows = playback("bare 40")[:5] + [f"managed 60 7 6 {6*MIB} 5 0 0 1 3", "closed"]
        data = collect(iter(rows).__next__, MIB, "v1", "managed", 65536, 1, legacy=True)
        self.assertNotIn("window_inspections", data)
        self.assertNotIn("collections", data)
        with self.assertRaises(ValueError):
            collect_rows(rows)

    def test_merged_reads_carry_whole_blocks_of_at_most_one_mebibyte(self):
        data = collect_rows(playback(f"managed 60 7 6 {6*MIB} 5 0 0 1 3"))
        self.assertEqual((data["read_requests"], data["read_bytes"]), (6, 6 * MIB))
        for counts in (f"5 {6*MIB}", f"385 {6*MIB}", f"6 {6*MIB - 4096}"):
            with self.subTest(counts=counts), self.assertRaises(ValueError):
                collect_rows(playback(f"managed 60 7 {counts} 5 0 0 1 3"))

    def test_missing_counts_and_wrong_hash_family_invalidate_the_whole_run(self):
        for end in ("0 0 0 1 3", "5 5 5 1 3", "5 0 0 0 0", "5 0 0 1 0", "6 0 0 1 3"):
            with self.subTest(counters=end), self.assertRaises(ValueError):
                collect_rows(playback(f"managed 60 7 384 {6*MIB} " + end))

    def test_one_borrowed_window_counts_as_one_ticket_but_hashes_all_its_pieces(self):
        rows = ["ticket 5 10 14 12 8388608"] * 8 + [f"readback {i} 2 3" for i in range(8)]
        data = collect_rows(rows + [f"managed 130 7 4096 {LENGTH} 16 4096 16 0 0 16 24", "closed"],
                            4 * MIB, "hybrid", "window")
        self.assertEqual(data["sample_bytes"], LENGTH)
        self.assertEqual(data["tails_ns"], [14] * 8)
        self.assertEqual(data["v2_leaf_hashes"], 4096)
        self.assertNotIn("seeks_ns", data)
        with self.assertRaises(ValueError):
            collect_rows(rows + [f"managed 130 7 4096 {LENGTH} 16 4095 16 0 0 16 24", "closed"],
                         4 * MIB, "hybrid", "window")

    def test_repeated_small_seeks_charge_the_observed_read_amplification(self):
        rows = ["ticket 5 1 1 1 262144"] * 256 + [f"readback {i} 1 3" for i in range(256)]
        data = collect_rows(rows + [f"managed 300 2 65536 {LENGTH*16} 0 65536 256 0 0 256 768", "closed"],
                            4 * MIB, "v2", "chunk", 262144)
        self.assertEqual(data["read_bytes"], 16 * LENGTH)
        self.assertEqual(data["v2_proof_hashes"], 256)
        with self.assertRaises(ValueError):
            collect_rows(rows + [f"managed 300 2 4096 {LENGTH} 0 4096 16 0 0 256 768", "closed"],
                         4 * MIB, "v2", "chunk", 262144)

    def test_partial_or_reordered_replies_never_become_diagnostics(self):
        for bad in ("-1", "00", "1.0", "1 1", "１２", "x" * 512):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                record("bare " + bad, "bare", 1)
        for position, invalid in ((1, "ticket 0 10 10 10 4096"), (1, "ticket 1 10 9 9 4096"),
                                  (2, "ticket 2 1 1 1 4095"), (5, "bare 39"), (6, "extra")):
            rows = playback("bare 40")
            rows[position] = invalid
            with self.subTest(position=position), self.assertRaises(ValueError):
                collect_rows(rows, mode="bare")

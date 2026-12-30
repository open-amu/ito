"""Synthetic block counters and scripted streams exercise the diagnostic without a transfer."""

import asyncio
import json
import os
from pathlib import Path
import socket
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

from bench.network.playback import cancels
from bench.network.playback.cancels import BLOCK, LENGTH, MIB


def sample(count=0, pieces=1):
    return dict(requests=LENGTH // BLOCK + 2, cancels=2, rejected=1, repeated_bytes=2 * BLOCK,
                redundant_bytes=BLOCK, duplicate_bytes=BLOCK, cancelled_bytes=0, late_bytes=BLOCK, end_game_bytes=0,
                unknown_bytes=0, timed_out_bytes=0, closing_bytes=0, payload_bytes=LENGTH + BLOCK, peers=3,
                supplier_bytes=[LENGTH // 2, LENGTH // 2, BLOCK], download_us=5000000,
                peak_slots=min(count, pieces, 8), peak_deadlines=min(count, pieces, 8),
                wait_us=[20] * (count // pieces), deadlines=count // 2, held=count // 2)


def encode(row):
    return json.dumps(row).encode("ascii") + b"\n"


class Evidence(unittest.TestCase):
    def test_every_piece_and_received_or_rejected_block_must_be_accounted_for(self):
        for width in cancels.WIDTHS:
            for arm, count in (("download", 0), ("playback", LENGTH // width)):
                row = sample(count)
                self.assertEqual(cancels.validate(encode(row), arm, width), row)
        for change in (dict(rejected=0), dict(requests=0), dict(payload_bytes=LENGTH), dict(wait_us=[]),
                       dict(supplier_bytes=[LENGTH, BLOCK, 0]), dict(held=0), dict(cancels=True),
                       dict(wait_us=[-1] * 64), dict(wait_us=[20_000_000] * 64), dict(download_us=0),
                       dict(late_bytes=0), dict(duplicate_bytes=0), dict(extra="raw"),
                       dict(peak_slots=2), dict(peak_deadlines=0), dict(peak_deadlines=2),
                       dict(supplier_bytes=[LENGTH // 2 - 1, LENGTH // 2 + 1, BLOCK])):
            with self.subTest(change=change), self.assertRaises(ValueError):
                cancels.validate(encode(dict(sample(64), **change)), "playback", MIB)
        line = encode(sample())
        for invalid in (line[:-1], line + line, b'{"requests":0,' + line[1:]):
            with self.assertRaises(ValueError):
                cancels.validate(invalid, "download", MIB)

    def test_each_window_wait_covers_all_its_pieces_under_both_limits(self):
        for width, pieces, slots in zip(cancels.WIDTHS, (32, 8, 2), (8, 8, 2)):
            row = sample(LENGTH // width, pieces)
            self.assertEqual(cancels.validate(encode(row), "window", width), row)
            for change in (dict(wait_us=[20] * (LENGTH // width)), dict(peak_slots=slots + 1),
                           dict(peak_deadlines=slots + 1), dict(held=0), dict(deadlines=1)):
                with self.subTest(width=width, change=change), self.assertRaises(ValueError):
                    cancels.validate(encode(dict(row, **change)), "window", width)

    def test_seed_must_supply_three_distinct_ports_without_addresses(self):
        self.assertEqual(cancels.ready(b"ready 1 3 65535\n"), [1, 3, 65535])
        for fields in (b"1 2", b"0 1 2", b"1 1 2", b"1 2 65536", b"127.0.0.1 1 2 3"):
            with self.assertRaises(ValueError):
                cancels.ready(b"ready " + fields + b"\n")


class Supervisor(unittest.IsolatedAsyncioTestCase):
    async def test_queued_chunks_and_half_close_share_the_delay_in_arrival_order(self):
        loop, source, target = Mock(), Mock(), Mock()
        loop.sock_recv = AsyncMock(side_effect=[b"a", b"b", b""])
        loop.sock_sendall = AsyncMock()
        loop.time.side_effect = [0, 0, 0, 0, 0.010, 0.010]
        with (patch.object(asyncio, "get_running_loop", return_value=loop),
              patch.object(asyncio, "sleep") as sleep):
            await cancels.forward(source, target)
        sleep.assert_awaited_once_with(0.010)
        self.assertEqual([call.args for call in loop.sock_sendall.await_args_list], [(target, b"a"), (target, b"b")])
        target.shutdown.assert_called_once_with(socket.SHUT_WR)

    async def test_malformed_ready_kills_and_reaps_seed_before_any_receiver_starts(self):
        seed = Mock(returncode=None, communicate=AsyncMock())
        seed.stdout.readline = AsyncMock(return_value=b"ready 1 2 2\n")
        with (tempfile.TemporaryDirectory() as directory,
              patch.dict(os.environ, ITO_LT_SEED="test"), self.assertRaises(ValueError),
              patch.object(asyncio, "create_subprocess_exec", return_value=seed) as launch):
            await cancels.trial(Path(directory), "playback", MIB)
        launch.assert_awaited_once()
        seed.kill.assert_called_once()
        seed.communicate.assert_awaited_once()

    async def test_wrong_seed_totals_fail_even_when_receiver_totals_balance(self):
        seed, receiver = Mock(), Mock()
        seed.stdin.drain = AsyncMock()
        seed.stdout.readline = AsyncMock(return_value=b"sent 1 2 3\n")
        receiver.stdout.readline = AsyncMock(return_value=encode(sample()))
        with (patch.object(cancels, "child") as child, patch.object(cancels, "finish"),
              self.assertRaisesRegex(ValueError, "supplier totals disagree")):
            child.return_value.__aenter__.return_value = receiver
            await cancels.receive(Path("."), seed, "download", MIB, [])

    async def test_four_reversed_pairs_get_fresh_workspaces_and_separate_cpu_deltas(self):
        with (patch.object(cancels, "trial", side_effect=lambda *_: sample()) as trial,
              patch.object(cancels, "cpu_us", side_effect=range(24)), patch.object(cancels, "verify") as verify,
              patch("builtins.print") as emit):
            await cancels.measure(MIB)
        rows = [json.loads(call.args[0]) for call in emit.call_args_list]
        for arm in ("playback", "window"):
            self.assertEqual([r["arm"] for r in rows if r["arm"] in ("download", arm)],
                             ["download", arm, arm, "download"] * 2)
        self.assertEqual([row["pair"] for row in rows], [i for i in range(1, 5) for _ in range(3)])
        self.assertTrue(all(row["cpu_us"] == 1 and row["width"] == MIB for row in rows))
        self.assertEqual(verify.call_count, 12)
        roots = {call.args[0] for call in trial.await_args_list}
        self.assertEqual(len(roots), 12)
        self.assertFalse(any(root.exists() for root in roots))

"""Late upload demand cannot qualify playback under contention."""

from unittest import IsolatedAsyncioTestCase, TestCase
from unittest.mock import AsyncMock, call

from bench.network.seed_session import mixed


class Barrier(IsolatedAsyncioTestCase):
    async def test_first_wave_is_waiting_on_every_seed_before_releasing_downloads(self):
        probe, peer = AsyncMock(), AsyncMock()
        probe.call.side_effect = [[], [100, 100, 0, 0, 100, 0, 0, 0, 0, 100]]
        await mixed.hold(probe, peer)
        self.assertEqual(probe.call.await_args_list, [call("hold"), call("held 100", 10)])
        peer.send.assert_awaited_once_with("wave")
        peer.read.assert_not_called()

    async def test_an_early_block_or_missing_peer_cannot_start_a_pair(self):
        for invalid in (99, 101):
            probe = AsyncMock()
            probe.call.side_effect = [[], [100, 100, 0, 0, invalid, 0, 0, 0, 0, 100]]
            with self.assertRaises(ValueError):
                await mixed.hold(probe, AsyncMock())


class Coverage(TestCase):
    def test_a_late_burst_or_a_truncated_transfer_cannot_cover_earlier_playback(self):
        valid = [[11, 20], [24, 30], [37, 42], [45, 55]]
        self.assertEqual(mixed.coverage(10, 50, 12, 48, valid), 2)
        for stamps in (valid[1:], valid[:-1], [[11, 11], [11, 11], *valid[1:]], [valid[0], valid[-1]],
                       [[9, 20], *valid[1:]], [*valid[:2], [29, 34], valid[-1]]):
            with self.assertRaises(ValueError):
                mixed.coverage(10, 50, 12, 48, stamps)

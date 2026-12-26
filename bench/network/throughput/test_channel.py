"""Check the window protocol on anonymous pipes without running a transfer."""

from contextlib import contextmanager
import os
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput import channel


@contextmanager
def pipe():
    reader, writer = os.pipe()
    with os.fdopen(reader, "rb") as stdout, os.fdopen(writer, "wb", buffering=0) as sender:
        yield channel.Channel(SimpleNamespace(stdout=stdout), 1), sender


def fragments(sender, *parts):
    # Each cadence call starts one wait, so no two fragments can arrive together.
    pending = iter(parts)

    def cadence():
        sender.write(next(pending))
        return 1

    return cadence


class Replies(unittest.TestCase):
    def test_a_live_pipe_delivers_one_reply_per_command_before_eof(self):
        with pipe() as (peer, sender):
            sender.write(b"ready 5000 1\n")
            self.assertEqual(peer.ready(1), "5000")
            sender.write(b"retired\n")
            self.assertEqual(peer.expect("retired"), [])

    def test_the_native_line_ending_may_arrive_in_two_reads(self):
        with pipe() as (peer, sender):
            reply = b"ready 5000 1" + os.linesep.encode("ascii")
            self.assertEqual(peer.ready(1, fragments(sender, reply[:-1], b"\n")), "5000")

    def test_eof_truncation_extra_output_and_invalid_line_endings_fail_closed(self):
        invalid = [b"", b"ready 5000 1", b"ready 5000 1\nextra", b"ready 5000 1\n\n",
                   b"ready 5000 1\r\r\n", b"ready 5000 \xff\n"]
        if os.name != "nt":
            invalid.append(b"ready 5000 1\r\n")
        for data in invalid:
            with self.subTest(data=data), pipe() as (peer, sender):
                sender.write(data)
                sender.close()
                with self.assertRaises(ValueError):
                    peer.ready(1)

    def test_the_size_limit_includes_all_fragments_and_the_newline(self):
        for size in (4096, 4097):
            with self.subTest(size=size), pipe() as (peer, sender):
                field = b"x" * (size - len(b"tag \n"))
                cadence = fragments(sender, b"tag " + field[:2000], field[2000:] + b"\n")
                if size == 4096:
                    self.assertEqual(peer.expect("tag", cadence), [field.decode("ascii")])
                else:
                    with self.assertRaises(ValueError):
                        peer.expect("tag", cadence)

    def test_a_partial_reply_keeps_sampling_until_the_original_peer_deadline(self):
        with pipe() as (peer, sender), patch.object(channel, "time") as clock:
            sender.write(b"ready ")
            clock.monotonic.return_value = 10
            peer.deadline = 15
            deadlines = []

            def wait(stdout, deadline):
                self.assertIs(stdout, peer.child.stdout)
                deadlines.append(deadline)
                if len(deadlines) == 1:
                    return True
                clock.monotonic.return_value = deadline
                return False

            with patch.object(channel.supervisor, "ready", wait), self.assertRaises(TimeoutError):
                peer.ready(1, Mock(side_effect=[1, 2, 60]))
            self.assertEqual(deadlines, [11, 12, 15])

"""Exercise the mount boundary without mounting or filling a real volume."""

from contextlib import contextmanager
import os
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import MagicMock, Mock, patch

from bench.network.isolation import check, pressure
from bench.network.playback.layout import MIB


@contextmanager
def disposable():
    with tempfile.TemporaryDirectory() as folder:
        directory = Path(folder)
        mount = MagicMock(spec=Path)
        mount.__fspath__.return_value = folder
        mount.lstat.side_effect = directory.lstat
        mount.parent.stat.return_value = SimpleNamespace(st_dev=-1)
        metadata = dict(FilesystemType="apfs", GlobalPermissionsEnabled=True,
                        BusProtocol="Disk Image", Internal=False, TotalSize=pressure.LIMIT)
        capacity = SimpleNamespace(f_frsize=4096, f_blocks=pressure.LIMIT // 4096)
        with patch.object(check, "image") as image, patch.object(pressure, "info", return_value=metadata) as info, \
             patch.object(os.path, "ismount", return_value=True), \
             patch.object(os, "fstatvfs", return_value=capacity), \
             patch.object(pressure, "fill", return_value=MIB) as fill:
            image.return_value.__enter__.return_value = mount
            yield SimpleNamespace(directory=directory, mount=mount, capacity=capacity, info=info,
                                  image=image, fill=fill)


class Prepared(unittest.TestCase):
    def test_one_attestation_and_one_injection_per_participant(self):
        with disposable() as fixture, patch.object(check, "seed") as seed, patch.object(check, "peer") as peer:
            seed.return_value = (Mock(), "1000", "topic")
            seed.return_value[0].child.poll.return_value = None
            client = peer.return_value.__enter__.return_value
            client.read.side_effect = ["fill", "free", "disk 1 1 0 99",
                                       f"healthy {MIB} 1 2 3", "closed"]
            with check.prepared_image(fixture.directory.parent) as target:
                fixture.info.assert_called_once_with(fixture.mount)
                result = check.execute(Path("binary"), "disk", prepared=target)
                self.assertEqual(result["filler_bytes"], MIB)
                self.assertIs(peer.call_args.args[-1], fixture.mount)
                self.assertEqual(client.send.call_count, 2)
                self.assertFalse(list(fixture.directory.iterdir()))
                fixture.image.return_value.__exit__.assert_not_called()
                with self.assertRaises(ValueError):
                    check.execute(Path("binary"), "disk", prepared=target)
                with self.assertRaises(ValueError), pressure.pressure(target):
                    self.fail("repeated injection")
                fixture.info.assert_called_once()
                fixture.fill.assert_called_once()
                seed.assert_called_once()
            fixture.image.return_value.__exit__.assert_called_once()

    def test_stale_or_ambiguous_target_is_rejected_before_opening_a_peer(self):
        with disposable() as fixture, patch.object(check, "seed") as seed:
            with check.prepared_image(fixture.directory.parent) as target:
                for mode, options in (("disconnect", {}), ("import", {}),
                                      ("disk", {"image_parent": fixture.directory})):
                    with self.assertRaises(ValueError):
                        check.execute(Path(), mode, prepared=target, **options)
                with self.assertRaises(ValueError):
                    check.execute(Path(), "disk", prepared=fixture.mount)
            with self.assertRaises(ValueError):
                check.execute(Path(), "disk", prepared=target)
            seed.assert_not_called()
            fixture.fill.assert_not_called()

    def test_substitution_or_resizing_before_injection_cannot_touch_the_replacement(self):
        for change in ("substitute", "resize", "unmount"):
            with self.subTest(change=change), disposable() as fixture, \
                 check.prepared_image(fixture.directory.parent) as target:
                target.claim()
                if change == "substitute":
                    other = fixture.directory / "replacement"
                    other.mkdir()
                    fixture.mount.lstat.side_effect = other.lstat
                elif change == "resize":
                    fixture.capacity.f_blocks += 1
                else:
                    os.path.ismount.return_value = False
                with self.assertRaises(ValueError), pressure.pressure(target):
                    self.fail("changed volume accepted")
                fixture.fill.assert_not_called()
                fixture.info.assert_called_once()

    def test_failed_attestation_or_detach_cannot_produce_a_valid_trial(self):
        with disposable() as fixture:
            fixture.info.return_value["Internal"] = True
            with self.assertRaises(ValueError), check.prepared_image(fixture.directory.parent):
                self.fail("unsafe volume")
            fixture.image.return_value.__exit__.assert_called_once()
        with disposable() as fixture:
            fixture.image.return_value.__exit__.side_effect = OSError("still attached")
            with self.assertRaises(OSError), check.prepared_image(fixture.directory.parent) as target:
                target.claim()
            with self.assertRaises(ValueError):
                target.path()

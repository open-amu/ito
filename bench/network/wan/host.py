"""Use the shared host ledger but keep Linux VM history separate from macOS."""

from pathlib import Path

from bench.baseline import budget, preflight, report, rusage, series, stats

from .scenario import MIB, require
from .summary import FIELDS


ROOT = Path(__file__).resolve().parents[3]
SERIES = ROOT / "target/baseline"


def planned(request):
    """Cover setup, calibration and whole rounds repeated after invalidation."""
    # An unshaped full dataset might finish before 660 seconds. Restrict that
    # link to short diagnostics and the disabled-disk source calibration.
    if request.playback:
        # Fixed 64 MiB media at both ends, plus a second full copy of each
        # for SQLite, staging and VM filesystem overhead.
        one = 4 * request.length
        maximum = 1 if request.smoke else stats.MAX_ROUNDS
        return (maximum + 2) * 2 * one, one
    limit = request.link.forward_mbit
    require(limit > 0 or request.smoke)
    peak = limit * 125_000 if limit else request.length // request.seconds + 1
    one = budget.forecast(rounds=1, paths=1, seconds=request.seconds,
                          peak=peak, fixed=128 << 20)
    controls = 3 if request.scenario == "netem" else 2
    maximum = 1 if request.smoke else stats.MAX_ROUNDS
    total = (2 * (maximum + 2) + 3 * controls) * one
    return total, one


class Session:
    def __init__(self, request, name, record, command, *, development=True):
        require(report.SAFE.fullmatch(name))
        self.request = request
        self.group = f"wan-{request.scenario}-{request.piece_bytes // MIB}m-{request.peers}"
        if request.playback:
            self.group = f"wan-play-{request.scenario}-{request.playback}-{request.piece_bytes}"
        device = preflight.machine(diagnostic=request.smoke)
        total, self.reserve = planned(request)
        prior, _, _ = series.previous(SERIES / "linux-vm" / name, device, record["tools"])
        self.writes = budget.Budget(rusage.device_written(), total, prior)
        self.manifest = dict(format=1, development=development, device=device, builds=[record],
                             commands=[command], writes=self.writes.record())
        report.validate(self.manifest)
        folder = report.private_destination(SERIES, "linux-vm", name, request.revision)
        self.output = report.Report(folder)
        # Every visible manifest must have a matching summary, even if the
        # supervisor is killed before the first participant is launched.
        self.finish("running")
        self.save()

    def observe(self, reserve=0):
        self.writes.check(rusage.device_written(), reserve=reserve)

    def save(self):
        self.manifest["writes"] = self.writes.record()
        self.output.write("manifest.json", self.manifest)

    def finish(self, result, outcome=None):
        groups = {self.group: outcome} if outcome else {}
        self.output.write("summary.json", dict(result=result, groups=groups),
                          FIELDS | {"groups", self.group})

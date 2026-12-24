"""Linux-only intervals are not comparable with Apple's process accounting."""

import os
from pathlib import Path

from .scenario import require


def cpu(pid):
    fields = (Path("/proc") / str(pid) / "stat").read_text().rsplit(")", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    return ticks * 1_000_000_000 // os.sysconf("SC_CLK_TCK")


class Window:
    """Only the candidate and its previously launched seeders may be live."""

    def __init__(self, request):
        self.request = request
        self.points = []
        self.sources = set()
        self.peak = 0
        self.total = self.exiting = 0

    def identify(self, pid):
        children = Path(f"/proc/self/task/{os.getpid()}/children").read_text()
        self.sources = set(map(int, children.split())) - {pid}
        require(len(self.sources) == self.request.peers)

    def snapshot(self, pid):
        data = (Path("/proc") / str(pid) / "io").read_text()
        io = dict(row.split(": ") for row in data.splitlines())
        # wchar counts logical write syscalls, including pipes. Do not
        # interpret it as device traffic or combine with macOS results.
        self.points.append((cpu(pid), sum(cpu(source) for source in self.sources),
                            int(io["wchar"]), int(io["write_bytes"])))

    def exiting_cpu(self, pid):
        self.exiting = cpu(pid)

    def observe(self, pid, second):
        if second == -1:
            self.identify(pid)
        if second == -2:
            self.exiting_cpu(pid)
        if second in (self.request.warmup, self.request.seconds):
            self.snapshot(pid)
        return True

    def reap(self, child, role):
        process, status, usage = os.wait4(child.pid, 0)
        require(process == child.pid)
        child.returncode = os.waitstatus_to_exitcode(status)
        if role == "candidate":
            self.peak = usage.ru_maxrss * 1024
            self.total = round((usage.ru_utime + usage.ru_stime) * 10**9)

    def results(self):
        start, end = self.points
        delta = [last - first for first, last in zip(start, end)]
        require(min(delta) >= 0 and self.peak > 0)
        return dict(cpu_ns=delta[0], source_cpu_ns=delta[1], logical_writes=delta[2],
                    total_cpu_ns=self.total, exiting_cpu_ns=self.exiting,
                    disk_writes=delta[3], peak_rss_bytes=self.peak)

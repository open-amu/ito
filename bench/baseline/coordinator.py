"""A session builds in isolation, then samples serially and publishes even partial evidence."""

import os
import shutil

from bench.baseline import assessment, budget, checkout, manifest, plans, preflight, programs
from bench.baseline import report, rounds, rusage, series, session


def revisions(args, root):
    commits = [checkout.revision(root, args.commit)]
    if args.compare:
        commits.append(checkout.revision(root, args.compare))
        if commits[0] == commits[1]:
            raise ValueError("comparison requires distinct builds")
    return commits


def _run(args, root, directory, host, builds, programs_, groups, commits, limit, peak):
    destination = report.Report(directory)
    metadata = {"format": 1, "device": host, "builds": builds, "development": not args.dedicated,
                "commands": [plans.command(args, group, commits) for group in groups],
                "writes": limit.record()}
    summary = {"result": "running", "groups": {}, "b01_method": series.B01_METHOD}
    fields = assessment.SUMMARY | {"groups", "b01_method"} | {group.name for group in groups}
    destination.write("summary.json", summary, fields)
    destination.write("manifest.json", metadata)
    try:
        with series.awake() as guard, series.watch_writes(limit):
            for group in groups:
                print(f"Measuring {group.name}", flush=True)
                try:
                    outcome = session.run(
                        group, programs_, destination, root / "target/baseline/fixtures",
                        limit, guard, peak)
                except rounds.DiagnosticFailure:
                    if not group.smoke:
                        raise
                    # A smoke batch shares its build, not its verdict. Keep
                    # the failed row and continue with the next workload.
                    outcome = {"decision": "unavailable", "samples": 0}
                summary["groups"][group.name] = outcome
                destination.write("summary.json", summary, fields)
            diagnostic = args.smoke or all(item["decision"] == "diagnostic"
                                           for item in summary["groups"].values())
            summary["result"] = "diagnostic" if diagnostic else "complete"
    except (rounds.Invalid, budget.Exhausted, KeyboardInterrupt) as error:
        summary["result"] = "budget" if isinstance(error, budget.Exhausted) else (
            "cancelled" if isinstance(error, KeyboardInterrupt) else str(error))
        raise
    finally:
        if summary["result"] == "running":
            summary["result"] = "diagnostic"
        try:
            limit.check(rusage.device_written())
        except budget.Exhausted:
            summary["result"] = "budget"
            raise
        finally:
            metadata["writes"] = limit.record()
            destination.write("manifest.json", metadata)
            destination.write("summary.json", summary, fields)
            if args.archive:
                name, checksum = destination.archive(args.archive.resolve(strict=True))
                print(f"Archive {name} SHA-256 {checksum}", flush=True)
    for name, outcome in summary["groups"].items():
        print(name, outcome["decision"])
    return summary


def execute(root, args):
    if not report.SAFE.fullmatch(args.series):
        raise ValueError("invalid series name")
    if args.archive and args.archive.resolve().is_relative_to(root):
        raise ValueError("archive must be outside the checkout")
    selected = plans.select(args)
    commits = revisions(args, root)
    base = root / "target/baseline"
    # Cold diagnostics still evict the system file cache. Check the same
    # scoped authorization before building or launching any participant.
    needs_purge = any(group.cache == "cold" for group in selected)
    host = preflight.machine(diagnostic=args.smoke and not needs_purge)
    with series.exclusive(base):
        formal_b01 = any(group.bench == "throughput" and not group.smoke for group in selected)
        prior, calibration, highest = series.previous(
            base / "macos" / args.series, host, manifest.toolchain(root), formal_b01=formal_b01)
        peak = highest or budget.RATE_LIMIT
        groups, planned = plans.prepare(selected, calibration, peak,
                                        shutil.disk_usage(preflight.VOLUME).free, bool(args.compare))
        budget.Budget(0, planned, prior)
        if not args.smoke:
            with series.awake() as pid:
                preflight.admit(os.getpid(), pid, max(group.peak(peak) for group in groups))
        with programs.builds(root, commits, groups) as (builds, binaries):
            programs.prepare_inputs(binaries[0], groups, base / "fixtures")
            # Compilation and fixture generation can leave the machine busy.
            # Admission never substitutes for the before/after measurements.
            if not args.smoke or needs_purge:
                with series.awake() as pid:
                    preflight.admit(os.getpid(), pid, max(group.peak(peak) for group in groups))
            series.reserve_week(base, len(groups) == len(plans.groups.GROUPS), not args.dedicated)
            limit = budget.Budget(rusage.device_written(), planned, prior)
            directory = report.private_destination(base, "macos", args.series, commits[0])
            return _run(args, root, directory, host, builds, binaries, groups, commits, limit, peak)

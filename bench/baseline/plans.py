"""Admit only groups whose windows, peak usage and write forecasts are supported."""

from dataclasses import replace

from bench.baseline import groups, rounds


def select(args):
    if args.command == "calibrate":
        return [groups.CALIBRATION]
    if len(set(args.group)) != len(args.group):
        raise ValueError("duplicate group")
    cold = any(groups.GROUPS[name].cache == "cold" for name in args.group)
    if args.allow_purge and not (args.smoke and cold):
        raise ValueError("--allow-purge only applies to cold diagnostics")
    if args.smoke and cold and not args.allow_purge:
        raise ValueError("cold diagnostics require --allow-purge")
    selected = []
    for name in args.group:
        group = groups.GROUPS[name]
        if args.smoke:
            group = replace(group, smoke=True, seconds=3, warmup=0)
        if args.dedicated:
            group = replace(group, hours=24)
        selected.append(group)
    return selected


def prepare(selected, calibration, peak, free, compare):
    plan = []
    for group in selected:
        if group.bench in ("throughput", "contention") and not (
                group.smoke or group.name == "calibration"):
            if not calibration:
                raise rounds.Invalid("unavailable")
            if not calibration["short"] and group.cache != "cold":
                group = replace(group, seconds=660, warmup=60)
                if group.mode != "seed" and peak * group.seconds >= group.length:
                    raise rounds.Invalid("unavailable")
        participants = len(group.paths(compare))
        trials = 1 if group.name == "calibration" or participants == 1 or group.smoke else 5
        cost = group.peak(peak)
        if cost * 3 > free * 2:
            raise rounds.Invalid("environment")
        plan.append((group, participants * trials * cost))
    return [item[0] for item in plan], sum(cost for _, cost in plan)


def command(args, group, commits):
    command = ["./tools/check.sh", "baseline", args.command, "--series", args.series,
               "--commit", commits[0]]
    if args.dedicated:
        command.append("--dedicated")
    if args.command == "session":
        command += ["--group", group.name]
        if args.smoke:
            command.append("--smoke")
            if group.cache == "cold":
                command.append("--allow-purge")
        if len(commits) > 1:
            command += ["--compare", commits[1]]
    return command

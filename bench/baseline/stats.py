"""Keep path medians distinct from paired evidence for adaptive comparisons."""

from math import comb, isfinite
from statistics import median

MIN_ROUNDS = 5
MAX_ROUNDS = 15
# A larger ratio is better only for goodput.
REGRESSION = {"goodput": 0.97, "cpu_per_gib": 1.05, "write_amplification": 1.05,
              "rss": 1.10, "p95": 1.10, "p99": 1.10}


def _checked(values, *, positive=False):
    data = list(values)
    if not data or any(type(x) not in (int, float) or not isfinite(x)
                       or x < 0 or (positive and x == 0) for x in data):
        raise ValueError("invalid observations")
    return data


def latency(values):
    """Nearest ranks avoid interpolation and unsupported p99 claims."""
    ordered = sorted(_checked(values))
    ranks = (50, 95, 99) if len(ordered) >= 1000 else (50, 95)
    return {f"p{rank}": ordered[(rank * len(ordered) - 1) // 100] for rank in ranks}


def interval(ratios):
    """Invert the two-sided sign test, using exact binomial tail counts."""
    ordered = sorted(_checked(ratios, positive=True))
    n = len(ordered)
    if not MIN_ROUNDS <= n <= MAX_ROUNDS:
        raise ValueError("unsupported round count")
    total = 2 ** n
    tail = 1
    trim = 0
    while 40 * (tail + comb(n, trim + 1)) <= total:
        trim += 1
        tail += comb(n, trim)
    return {"low": ordered[trim], "high": ordered[n - 1 - trim],
            "coverage": 1 - 2 * tail / total}


def dispersion(values):
    data = _checked(values, positive=True)
    center = median(data)
    mad = median(abs(x - center) for x in data)
    return {"median": center, "mad": mad, "relative_mad": mad / center}


def _decision(low, high, ratio, comparison):
    if comparison == "loopback":
        if low <= 0.95 <= high:
            return "undecided"
        return "pass" if ratio >= 0.95 and low > 0.95 else "fail"
    if comparison == "wan":
        return "observed"
    threshold = REGRESSION[comparison]
    lower, upper = sorted((threshold, round(2 - threshold, 6)))
    if low <= lower <= high or low <= upper <= high:
        return "undecided"
    if high < lower:
        return "regression" if threshold < 1 else "improvement"
    if low > upper:
        return "improvement" if threshold < 1 else "regression"
    return "stable"


def compare(reference, candidate, comparison="loopback"):
    """Compare complete rounds in arrival order, never sorting paths before pairing."""
    if comparison not in {"loopback", "wan", *REGRESSION}:
        raise ValueError("unknown comparison")
    first = _checked(reference, positive=True)
    second = _checked(candidate, positive=True)
    if len(first) != len(second):
        raise ValueError("incomplete pair")
    base = dispersion(first)
    test = dispersion(second)
    ratio = test["median"] / base["median"]
    pairs = [b / a for a, b in zip(first, second)]
    bounds = interval(pairs)
    decision = _decision(bounds["low"], bounds["high"], ratio, comparison)
    noisy = max(base["relative_mad"], test["relative_mad"]) > 0.05
    extend = (decision == "undecided" or noisy) and len(first) + 2 <= MAX_ROUNDS
    return {"reference": base, "candidate": test, "ratio": ratio,
            "pairs": pairs, "paired_median": median(pairs), "interval": bounds,
            "decision": "extend" if extend else decision, "noisy": noisy}

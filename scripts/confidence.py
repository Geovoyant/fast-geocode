"""Measure reliability of the first result from the calibrate-confidence example."""

import argparse
import json
import math
from collections import defaultdict
from statistics import fmean


def reliability(rows, field):
    bins = [[] for _ in range(10)]
    for row in rows:
        p = row[field]
        if not 0 <= p <= 1 or type(row["correct"]) is not bool:
            raise ValueError("expected a probability and a binary label")
        bins[min(9, int(p * 10))].append(row)
    if not rows:
        return None
    histogram = []
    gap = 0
    for i, group in enumerate(bins):
        if group:
            mean = fmean(r[field] for r in group)
            observed = fmean(r["correct"] for r in group)
            gap += len(group) * abs(mean - observed)
            histogram.append(dict(lower=i / 10, n=len(group), mean=mean, observed=observed))
    return dict(
        n=len(rows),
        correct=sum(r["correct"] for r in rows),
        mean=fmean(r[field] for r in rows),
        observed=fmean(r["correct"] for r in rows),
        brier=fmean((r[field] - r["correct"]) ** 2 for r in rows),
        ece=gap / len(rows),
        bins=histogram,
    )


def threshold(rows, minimum):
    accepted = [r for r in rows if r["scaled"] is not None and r["scaled"] >= minimum]
    n = len(accepted)
    if not n:
        return dict(accepted=0, coverage=0)
    p = fmean(r["correct"] for r in accepted)
    z = 1.96
    center = p + z**2 / (2 * n)
    delta = z * math.sqrt((p * (1 - p) + z**2 / (4 * n)) / n)
    return dict(
        accepted=n,
        coverage=n / len(rows),
        mean=fmean(r["scaled"] for r in accepted),
        observed=p,
        wilson95=[(center + d) / (1 + z**2 / n) for d in (-delta, delta)],
    )


def report(rows):
    scored = [r for r in rows if r["scaled"] is not None]
    eligible = [r for r in scored if not r["fallback"]]
    return dict(
        queries=len(rows),
        empty=sum(r["correct"] is None for r in rows),
        unscored=sum(r["correct"] is not None and r["scaled"] is None for r in rows),
        fallback=sum(r["fallback"] for r in rows),
        all_scored=reliability(scored, "scaled"),
        raw=reliability(eligible, "raw"),
        scaled=reliability(eligible, "scaled"),
        thresholds={str(t): threshold(rows, t) for t in (0.8, 0.9, 0.95, 0.99)},
    )


def evaluate(references, scores):
    groups = defaultdict(list)
    for ref, score in zip(map(json.loads, references), map(json.loads, scores), strict=True):
        if ref["id"] != score["id"]:
            raise ValueError("reference and score IDs disagree")
        if ref["split"] != "test":
            continue
        source = ref.get("source", "unknown")
        groups["all"].append(score)
        groups[f"source/{source}"].append(score)
        groups[f"state/{ref['state']}"].append(score)
        if "kind" in ref:
            groups[f"source/{source}/{ref['kind']}"].append(score)
    if not groups:
        raise ValueError("no test cases")
    return {key: report(rows) for key, rows in sorted(groups.items())}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("references")
    parser.add_argument("scores")
    args = parser.parse_args()
    with open(args.references) as references, open(args.scores) as scores:
        print(json.dumps(evaluate(references, scores), indent=2, allow_nan=False))

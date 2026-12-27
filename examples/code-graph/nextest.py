"""The tests of the graph as `cargo nextest` knows them: what each took, and how to ask for some."""

import re
from collections import defaultdict

# `PASS [   0.004s] (   1/5617) oleaph-codec format::tests::frames_roundtrip`
PASSED = re.compile(r"PASS \[\s*([\d.]+)s\] (?:\([^)]*\) )?(\S+) (\S+)")
COLOR = re.compile(r"\x1b\[[0-9;]*m")
# What most tests take, for those not seen yet.
MOST_TAKE = 0.05
# What each takes besides, to start it: without it the shortest would all go first.
START = 0.02


def name(path):
    """The binary and the test that an item's path is: `oleaph-node::console tenants::pays`."""
    crate, inside = path.split(" ", 1)
    kind, *rest = inside.removesuffix("().").split("/")
    if kind == "lib":
        return crate, "::".join(rest)
    binary, *rest = rest
    where = binary if kind == "test" else f"{kind}/{binary}"
    return f"{crate}::{where}", "::".join(rest)


def taken(lines):
    """What each test took, of what a run of them printed."""
    found = map(PASSED.search, (COLOR.sub("", line) for line in lines))
    return {(at[2], at[3]): float(at[1]) for at in found if at}


def fitting(rows, took, seconds):
    """The tests of `rows` that find the most in `seconds` of one core."""

    def takes(row):
        return took.get(name(row["path"]), MOST_TAKE) + START

    chosen = []
    for row in sorted(rows, key=lambda row: -row["points"] / takes(row)):
        if takes(row) <= seconds:
            seconds -= takes(row)
            chosen.append(row)
    return chosen


def arguments(rows):
    """What to give `cargo nextest run` for it to build and run these alone."""
    by_binary = defaultdict(list)
    for row in rows:
        binary, test = name(row["path"])
        by_binary[binary].append(test)
    asked = " | ".join(
        f"(binary_id(={binary}) & ({' | '.join(f'test(={test})' for test in sorted(tests))}))"
        for binary, tests in sorted(by_binary.items())
    )
    packages = sorted({binary.split("::")[0] for binary in by_binary})
    return [part for package in packages for part in ("-p", package)] + ["-E", asked]

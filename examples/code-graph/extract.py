#!/usr/bin/env python3
"""Makes a code graph of a SCIP index that rust-analyzer wrote.

    rust-analyzer scip <repository> --output index.scip
    extract.py index.scip <repository> > graph.jsonl

The repository is to stand as it did when the index was written: the commit it
stands at goes in as well, for `git diff` to begin at.

A node is an item: a function, a type, a constant. An edge says that a change
of where it leads may be felt where it leaves:

    (caller)-[:CALLS]->(function)       names it, mostly to call it
    (item)-[:USES]->(type or constant)  names it, a field or a variant of it
    (trait method)-[:MAY_RUN]->(method) an implementation a call may come to
    (type)-[:MAY_RUN]->(method)         one of a trait from elsewhere, which runs
                                        without its name: `Drop`, `From`, `Iterator`
    (item)-[:MAY_RUN]->(main)           of a program that a test starts

so what a change may affect is all that leads to it, any number of edges back.
"""

import bisect
import collections
import hashlib
import itertools
import json
import pathlib
import re
import subprocess
import sys

import scip

# `SymbolInformation.Kind` of SCIP.
FUNCTIONS = {
    17: "Function",
    26: "Function",
    80: "Function",
    70: "Function",
    66: "Function",
}
OTHERS = {
    11: "Type",
    49: "Type",
    53: "Trait",
    55: "Type",
    59: "Type",
    8: "Constant",
    82: "Constant",
    25: "Macro",
}
LABELS = FUNCTIONS | OTHERS
# How much of an item is searched for words: what it is for is said at its start.
MOST_TEXT = 4000
TEST = re.compile(r"#\[(?:\w+::)*test\b|#\[test_case")
# `…/impl#[Type][Trait]method().`, each part in backticks when it is no plain name.
PART = r"\[(`(?:[^`]|``)*`|[^\]]*)\]"
IMPLEMENTED = re.compile(rf"impl#{PART}{PART}(\w+)\(\)\.$")
DECLARED = re.compile(r"(\w+)#(\w+)\(\)\.$")
# A test that starts a program names the file cargo built, not the code in it.
STARTED = re.compile(r"CARGO_BIN_EXE_([\w-]+)")
PROGRAM = re.compile(r"\bbin/([^/]+)/main\(\)\.$")


def plain(trait):
    """`Read<Bytes>` or `io::Read` as `Read`."""
    return trait.strip("`").split("<")[0].split("::")[-1]


def owner(symbol, items):
    """The item that `symbol` is or is a part of: a variant's or a field's type."""
    while symbol not in items:
        cut = symbol.rstrip("#.").rfind("#")
        if cut < 0:
            return None
        symbol = symbol[: cut + 1]
    return symbol


def crate_of(symbol):
    return symbol.split(" ", 4)[2]


def bodies_of(document):
    """Each definition of `document`, and where it begins and ends.

    What one call of a macro defines, such as the tests in a `proptest!`, is
    said to be as large as the call: each then goes on until the next begins.
    """
    defined = [
        found
        for found in document.occurrences
        if found.is_definition and not found.symbol.startswith("local ")
    ]
    alike = collections.defaultdict(list)
    for found in defined:
        alike[found.body or (found.start, found.end)].append(found)
    for (first, last), together in alike.items():
        together.sort(key=lambda found: found.start)
        begins = [found.start for found in together] if len(together) > 1 else [first]
        for found, begin, end in zip(together, begins, begins[1:] + [last]):
            yield found, begin, end


def nearest(symbol, types):
    """Those of `types` whose modules `symbol`'s have the most in common with."""

    def shared(other):
        pairs = zip(re.split("[/ ]", symbol), re.split("[/ ]", other))
        return sum(
            1 for _ in itertools.takewhile(lambda pair: pair[0] == pair[1], pairs)
        )

    most = max(map(shared, types), default=0)
    return [other for other in types if shared(other) == most]


def main(index, root):
    root = pathlib.Path(root)
    documents = list(scip.documents(index))
    kinds = collections.ChainMap(*[document.kinds for document in documents])
    items = {}
    started = []
    for document in documents:
        text = (root / document.path).read_text().split("\n")
        for found, (first, _), (last, _) in bodies_of(document):
            label = LABELS.get(kinds.get(found.symbol, 0))
            if label is None:
                continue
            labels = [label]
            above = first
            while above > 0 and text[above - 1].lstrip().startswith(("#[", "//")):
                above -= 1
            if label == "Function" and TEST.search(
                "\n".join(text[above : found.start[0] + 1])
            ):
                labels.append("Test")
            body = "\n".join(text[above : last + 1])
            started += [(found.symbol, name) for name in STARTED.findall(body)]
            items.setdefault(
                found.symbol,
                {
                    "labels": labels,
                    "name": text[found.start[0]][found.start[1] : found.end[1]],
                    "path": f"{crate_of(found.symbol)} {found.symbol.split(' ', 4)[4]}",
                    "crate": crate_of(found.symbol),
                    "file": document.path,
                    "line": found.start[0] + 1,
                    "first": above + 1,
                    "last": last + 1,
                    "digest": hashlib.sha256(body.encode()).hexdigest()[:16],
                    "text": body[:MOST_TEXT],
                },
            )

    edges = set()
    outside = collections.Counter()
    for document in documents:
        bodies = sorted(
            (begin, end, found.symbol)
            for found, begin, end in bodies_of(document)
            if found.symbol in items
        )
        starts = [body[0] for body in bodies]
        for found in document.occurrences:
            if found.is_definition or found.symbol.startswith("local "):
                continue
            target = owner(found.symbol, items)
            if target is None:
                continue
            # The innermost item around it is the last to begin of those not over.
            at = bisect.bisect_right(starts, found.start) - 1
            while at >= 0 and bodies[at][1] < found.end:
                at -= 1
            if at < 0:
                outside[items[target]["labels"][0]] += 1
                continue
            source = bodies[at][2]
            if source != target:
                is_call = items[target]["labels"][0] == "Function"
                edges.add((source, "CALLS" if is_call else "USES", target))

    declared, types = collections.defaultdict(list), collections.defaultdict(list)
    for symbol, item in items.items():
        if (found := DECLARED.search(symbol)) and "impl#" not in symbol:
            declared[found.groups()].append(symbol)
        if item["labels"] == ["Type"]:
            types[item["crate"], item["name"]].append(symbol)
    for symbol, item in items.items():
        if found := IMPLEMENTED.search(symbol):
            callers = declared[plain(found[2]), found[3]]
            callers = callers or nearest(symbol, types[item["crate"], plain(found[1])])
            edges.update((caller, "MAY_RUN", symbol) for caller in callers)

    mains = {found[1]: symbol for symbol in items if (found := PROGRAM.search(symbol))}
    edges.update(
        (symbol, "MAY_RUN", mains[name]) for symbol, name in started if name in mains
    )

    numbers = {symbol: number for number, symbol in enumerate(items)}
    commit = subprocess.run(
        ["git", "-C", root, "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    print(json.dumps({"commit": commit}))
    for item in items.values():
        print(json.dumps({"node": item}))
    for source, label, target in sorted(edges):
        print(json.dumps({"edge": [numbers[source], label, numbers[target]]}))
    count = collections.Counter(
        label for item in items.values() for label in item["labels"]
    )
    print(
        dict(count),
        dict(collections.Counter(edge[1] for edge in edges)),
        "outside any item:",
        dict(outside),
        file=sys.stderr,
    )


main(*sys.argv[1:])

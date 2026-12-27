"""Which tests a change is likeliest to break, of those that it may affect.

Two orders are put together for each item that changed: how much of what a test
reaches is that item (`graph.back`), and how alike the words of the two are, by
BM25. Each sees what the other does not: a test may reach an item through much
that has nothing to do with it, and one that names it may be far away. What
counts in both is only the place in the order, as their numbers have no common
scale (reciprocal rank fusion). Each changed item has its say, however many
tests use the others: one order for all would begin with those of the item that
is used most.
"""

import math
import re
from collections import Counter, defaultdict

import graph

# How much less the first of an order counts for than all of it.
STEADY = 20
# With more changed items than this, those of a file are taken as one.
APART = 64
# BM25's own: how soon a word said again adds no more, and how much length counts.
AGAIN, LENGTH = 1.2, 0.75
# How often a word of the change counts at most.
SAID = 3
# What all Rust says.
COMMON = frozenset(
    "fn let mut self pub use the a of is to in and it that for as if else match return ok some "
    "none err unwrap test assert eq usize u8 u64 u32 bool new vec".split()
)


def words(text):
    """The words of code: a name counts whole, and by each of its parts."""
    said = []
    for name in re.findall(r"[A-Za-z][A-Za-z0-9]*", text.replace("_", " ")):
        parts = re.findall(r"[A-Z]+(?![a-z])|[A-Z]?[a-z0-9]+", name)
        said += [part.lower() for part in parts]
        if len(parts) > 1:
            said.append(name.lower())
    return Counter(word for word in said if len(word) > 1 and word not in COMMON)


class Alike:
    """How alike texts are to others, by the words they share."""

    def __init__(self, texts):
        self.said = {path: words(text) for path, text in texts.items()}
        self.lengths = {path: said.total() for path, said in self.said.items()}
        self.usual = sum(self.lengths.values()) / max(1, len(texts)) or 1
        self.holding = Counter(word for said in self.said.values() for word in said)

    def score(self, asked, path):
        said, total = self.said[path], 0.0
        long = 1 - LENGTH + LENGTH * self.lengths[path] / self.usual
        for word in asked.keys() & said.keys():
            holding = self.holding[word]
            rare = math.log(1 + (len(self.said) - holding + 0.5) / (holding + 0.5))
            often = said[word] * (AGAIN + 1) / (said[word] + AGAIN * long)
            total += min(asked[word], SAID) * rare * often
        return total


async def texts(db, paths):
    """The code of the items at `paths`, each after its path."""
    paths = list(paths)
    found = await graph.each(
        db.get_many(graph.CODE, some) for some in graph.chunks(paths)
    )
    return dict(zip(paths, (text or "" for some in found for text in some)))


async def affected(db, changed, deep):
    """What a change of the items `changed` may affect: the tests likeliest to break first."""
    groups = defaultdict(list)
    for item in changed:
        groups[item["path"] if len(changed) <= APART else item["file"]].append(item)
    found = await graph.each(
        graph.affected(db, [item["id"] for item in some], deep)
        for some in groups.values()
    )

    # A test that itself changed is to run as well.
    rows = {
        item["path"]: item | {"away": 0, "weight": 1.0}
        for item in changed
        if item["is_test"]
    }
    points = Counter({path: 2 / STEADY for path in rows})
    for row in (row for some in found for row in some):
        known = rows.setdefault(row["path"], row | {"weight": 0.0})
        known["away"] = min(known["away"], row["away"])
        known["weight"] += row["weight"]
    tests = [path for path, row in rows.items() if row["is_test"]]
    code = await texts(db, {*tests, *(item["path"] for item in changed)})
    alike = Alike({path: code[path] for path in tests})
    for some, near in zip(groups.values(), found):
        asked = words("\n".join(code[item["path"]] for item in some))
        weights = {row["path"]: row["weight"] for row in near if row["is_test"]}
        scores = {path: alike.score(asked, path) for path in weights}
        for order in (weights, scores):
            best = sorted(order, key=lambda path: (-order[path], path))
            for place, path in enumerate(best):
                points[path] += 1 / (STEADY + place)
    return sorted(
        (row | {"points": points[path]} for path, row in rows.items()),
        key=lambda row: (-row["points"], -row["weight"], row["path"]),
    )

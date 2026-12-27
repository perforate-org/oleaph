"""A code graph in a namespace of Oleaph DB: kept up to date, and asked."""

import asyncio
import itertools
import json
import re
import subprocess
import urllib.parse
import urllib.request
from collections import Counter, defaultdict

from oleaph import Map, t

LABELS = ("Function", "Test", "Type", "Trait", "Constant", "Macro")
EDGES = ("CALLS", "USES", "MAY_RUN")
PROPERTIES = (
    "path",
    "name",
    "crate",
    "file",
    "line",
    "first",
    "last",
    "digest",
    "edges",
)
LEADING = "|".join(EDGES)

# The code itself, by the item's path, for the namespace's search to find words in.
CODE = Map("code", t.text, t.text)

# How likely a walk along the edges goes on at each item (see `back`).
ON = 0.9

# How much one query changes, and how many are under way at once.
CHUNK = 500
AT_ONCE = 8

DECLARED = (
    "CREATE CONSTRAINT item_path IF NOT EXISTS FOR (x:Item) REQUIRE x.path IS UNIQUE",
    "CREATE INDEX item_name IF NOT EXISTS FOR (x:Item) ON (x.name)",
    "CREATE INDEX item_file IF NOT EXISTS FOR (x:Item) ON (x.file)",
)


async def each(work):
    """Runs all of `work`, a few at once."""
    gate = asyncio.Semaphore(AT_ONCE)

    async def one(task):
        async with gate:
            return await task

    return await asyncio.gather(*map(one, work))


def chunks(rows):
    return map(list, itertools.batched(rows, CHUNK))


async def held(db):
    """What the graph holds: each item by its path, its edges, and its commit."""
    now = db.graph.snapshot()
    columns = ", ".join(f"x.{name} AS {name}" for name in PROPERTIES)
    labels = ", ".join(f"x IS LABELED {label} AS is_{label}" for label in LABELS)
    rows = (
        await now.gql(f"MATCH (x:Item) RETURN element_id(x) AS id, {columns}, {labels}")
    ).rows
    paths = {row["id"]: row["path"] for row in rows}
    items = {
        row["path"]: {name: row[name] for name in PROPERTIES}
        | {"labels": [label for label in LABELS if row[f"is_{label}"]]}
        for row in rows
    }
    ids = {path: id for id, path in paths.items()}
    edges = set()
    for label in EDGES:
        found = await now.gql(
            f"MATCH (a:Item)-[:{label}]->(b:Item) RETURN element_id(a) AS a, element_id(b) AS b"
        )
        edges.update((paths[row["a"]], label, paths[row["b"]]) for row in found.rows)
    return ids, items, edges


def read(lines):
    """The graph in a file that `extract.py` wrote."""
    commit, items, edges = None, [], []
    for line in map(json.loads, lines):
        if "node" in line:
            items.append(line["node"])
        elif "edge" in line:
            edges.append(line["edge"])
        else:
            commit = line["commit"]
    paths = [item["path"] for item in items]
    texts = {item["path"]: item.pop("text") for item in items}
    leading = Counter(a for a, _, _ in edges)
    for number, item in enumerate(items):
        item["labels"].sort(key=LABELS.index)
        item["edges"] = leading[number]
    return (
        commit,
        {item["path"]: item for item in items},
        {(paths[a], label, paths[b]) for a, label, b in edges},
        texts,
    )


async def sync(db, lines):
    """Makes the graph what `lines` say, changing only what differs.

    Each query makes all of its changes or none, but the queries are many: who
    asks meanwhile may find some of the changes made and some not. The commit is
    taken away first and written last, so that one who finds none knows. Run
    again, it goes on from wherever an earlier one stopped.
    """
    commit, items, edges, texts = read(lines)
    for declared in DECLARED:
        await db.gql(declared)
    await db.gql("MATCH (s:Source) DETACH DELETE s")
    ids, had, joined = await held(db)

    # The texts go first: were the graph to say so before, one that was not
    # written as this stopped would never be.
    changed = {
        path
        for path in items
        if path not in had or had[path]["digest"] != items[path]["digest"]
    }
    await each(db.put(CODE, path, f"{path}\n{texts[path]}") for path in changed)
    await each(db.delete(CODE, path) for path in had.keys() - items.keys())

    gone = [ids[path] for path in had.keys() - items.keys()]
    # An item whose labels changed is another item under the same path.
    anew = {
        path
        for path in had.keys() & items.keys()
        if had[path]["labels"] != items[path]["labels"]
    }
    gone += [ids[path] for path in anew]
    joined = {
        edge
        for edge in joined
        if not anew & {edge[0], edge[2]} and {edge[0], edge[2]} <= items.keys()
    }
    await each(
        db.gql(
            "FOR id IN $ids MATCH (x:Item) WHERE element_id(x) = id DETACH DELETE x",
            ids=some,
        )
        for some in chunks(gone)
    )

    fresh = defaultdict(list)
    for path in (items.keys() - had.keys()) | anew:
        item = items[path]
        fresh[tuple(item["labels"])].append({name: item[name] for name in PROPERTIES})
    given = ", ".join(f"{name}: i.{name}" for name in PROPERTIES)
    added = await each(
        db.gql(
            f"FOR i IN $items INSERT (x:Item&{'&'.join(labels)} {{{given}}}) "
            "RETURN x.path AS path, element_id(x) AS id",
            items=some,
        )
        for labels, all_of_them in fresh.items()
        for some in chunks(all_of_them)
    )
    ids |= {row["path"]: row["id"] for rows in added for row in rows.rows}

    differ = [
        {"id": ids[path]} | {name: items[path][name] for name in PROPERTIES}
        for path in (had.keys() & items.keys()) - anew
        if any(had[path][name] != items[path][name] for name in PROPERTIES)
    ]
    changing = ", ".join(
        f"x.{name} = i.{name}" for name in PROPERTIES if name != "path"
    )
    await each(
        db.gql(
            f"FOR i IN $items MATCH (x:Item) WHERE element_id(x) = i.id SET {changing}",
            items=some,
        )
        for some in chunks(differ)
    )

    ends = "FOR e IN $edges MATCH (a:Item), (b:Item) WHERE element_id(a) = e.a AND element_id(b) = e.b"
    for change, those in (("DELETE", joined - edges), ("INSERT", edges - joined)):
        by_label = defaultdict(list)
        for a, label, b in sorted(those):
            by_label[label].append({"a": ids[a], "b": ids[b]})
        await each(
            db.gql(
                f"{ends} INSERT (a)-[:{label}]->(b)"
                if change == "INSERT"
                else "FOR e IN $edges MATCH (a:Item)-[r:" + label + "]->(b:Item) "
                "WHERE element_id(a) = e.a AND element_id(b) = e.b DELETE r",
                edges=some,
            )
            for label, all_of_them in by_label.items()
            for some in chunks(all_of_them)
        )

    await db.gql("INSERT (:Source {commit: $commit})", commit=commit)
    return {
        "items": len(items),
        "edges": len(edges),
        "items added": sum(map(len, fresh.values())),
        "items removed": len(gone),
        "items changed": len(differ),
        "edges added": len(edges - joined),
        "edges removed": len(joined - edges),
        "texts written": len(changed),
    }


def back(deep):
    """The query for all that leads to any of `$ids` in at most `deep` edges.

    A step back along the edges is one part of it, and `NEXT` hands the items
    it came to, each once, to the next part. To ask for the walks of `{1,n}`
    edges instead would follow every way there is to each item, and there are
    far more of those.

    With each item come its fewest edges away, and a weight: how often a walk
    from it that takes any of its edges alike, and ends at each with a chance
    of `1 - ON`, comes to one of `$ids`. What does little but use them weighs
    more than what uses them among much else. Each step works both out anew
    of those of the items one edge on, for which `$ids` stay in it throughout.
    """
    step = (
        "MATCH p = (a)<-[:{leading}]-{{0,1}}(b:Item) "
        "FILTER path_length(p) = 1 OR d = 0 "
        "RETURN b AS a, min(d + path_length(p)) AS d, "
        "sum(CASE WHEN path_length(p) = 0 THEN 1.0 ELSE w * {on} / b.edges END) AS w GROUP BY b"
    ).format(leading=LEADING, on=ON)
    parts = [
        "FOR id IN $ids MATCH (a:Item) WHERE element_id(a) = id RETURN a, 0 AS d, 1.0 AS w"
    ]
    parts += [step] * deep
    parts.append(
        "FILTER d > 0 RETURN d AS away, w AS weight, a IS LABELED Test AS is_test, a.path AS path, "
        "a.crate AS crate, a.file AS file, a.line AS line ORDER BY weight DESC, path"
    )
    return " NEXT ".join(parts)


async def named(db, name, file=""):
    """The items called `name`, or whose path it is, in files whose path has `file` in it."""
    found = await db.gql(
        "MATCH (x:Item) WHERE x.name = $name RETURN element_id(x) AS id, x.path AS path, "
        "x.file AS file, x.line AS line, x IS LABELED Test AS is_test "
        "UNION MATCH (x:Item) WHERE x.path = $name RETURN element_id(x) AS id, x.path AS path, "
        "x.file AS file, x.line AS line, x IS LABELED Test AS is_test",
        name=name,
    )
    return sorted(
        (row for row in found.rows if file in row["file"]), key=lambda row: row["path"]
    )


async def affected(db, ids, deep):
    """What a change of the items `ids` may affect, the likeliest first."""
    return (await db.gql(back(deep), ids=list(ids))).rows if ids else []


async def changed(db, repository, until=None):
    """The items that differ between the graph's commit and `until`, or the working tree.

    The lines that `git diff` takes away or adds after are those of the graph's
    commit, so the graph itself says which items they are in. An item that is
    new since is in none, but what was changed to use it is.
    """
    source = (await db.gql("MATCH (s:Source) RETURN s.commit AS commit")).rows
    if not source:
        raise SystemExit("the graph is empty or being changed: run sync")
    asked = [
        "git",
        "-C",
        repository,
        "diff",
        "-U0",
        "--no-renames",
        "--no-ext-diff",
        "--no-relative",
        "--src-prefix=a/",
        source[0]["commit"],
    ]
    diff = await asyncio.to_thread(
        subprocess.run,
        asked + ([until] if until else []) + ["--", ":(top)*.rs"],
        check=True,
        capture_output=True,
        text=True,
    )
    hunks, file = defaultdict(list), None
    for line in diff.stdout.splitlines():
        if line.startswith("--- "):
            file = line[6:] if line.startswith("--- a/") else None
        elif file and (at := re.match(r"@@ -(\d+)(?:,(\d+))? ", line)):
            first, count = int(at[1]), int(at[2] or 1)
            # What is only added comes after the line `first`, and touches an
            # item only when both it and the line after are the item's.
            hunks[file].append(
                (first, first + count - 1) if count else (first + 1, first)
            )
    found = await db.gql(
        "FOR f IN $files MATCH (x:Item) WHERE x.file = f RETURN element_id(x) AS id, x.path AS path, "
        "x.file AS file, x.line AS line, x.first AS first, x.last AS last, "
        "x IS LABELED Test AS is_test",
        files=list(hunks),
    )
    touched = {}
    for file, spans in hunks.items():
        there = [row for row in found.rows if row["file"] == file]
        for first, last in spans:
            around = [
                row for row in there if row["first"] <= last and first <= row["last"]
            ]
            # Of items one in another, a change inside the inner one is its own.
            for row in around:
                inner = any(
                    row is not other
                    and row["first"] <= other["first"] <= first
                    and last <= other["last"] <= row["last"]
                    for other in around
                )
                if not inner:
                    touched[row["id"]] = row
    return sorted(touched.values(), key=lambda row: row["path"])


def search(address, namespace, words, most):
    """The paths of the items whose text best matches `words`, best first."""
    asked = urllib.parse.urlencode({"q": words, "most": most})
    with urllib.request.urlopen(
        f"http://{address}/{namespace}/_search?{asked}"
    ) as answered:
        return json.load(answered)["hits"]


async def found(db, address, namespace, words, most):
    """The items that `words` are about, each with what is one edge from it."""
    hits = await asyncio.to_thread(
        search, address, namespace, words, min(100, most * 4)
    )
    paths = list(dict.fromkeys(key_of(hit["key"]) for hit in hits))[:most]
    now = db.graph.snapshot()
    rows = (
        await now.gql(
            "FOR path IN $paths MATCH (x:Item) WHERE x.path = path "
            "RETURN x.path AS path, x.file AS file, x.line AS line",
            paths=paths,
        )
    ).rows
    # What of the texts found has gone since is no longer in the graph.
    by_path = {row["path"]: row | {"callers": [], "callees": []} for row in rows}
    for near, edge in (
        ("callers", f"<-[:{LEADING}]-"),
        ("callees", f"-[:{LEADING}]->"),
    ):
        beside = await now.gql(
            f"FOR path IN $paths MATCH (x:Item){edge}(y) WHERE x.path = path "
            "RETURN DISTINCT x.path AS path, y.path AS other ORDER BY other",
            paths=list(by_path),
        )
        for row in beside.rows:
            by_path[row["path"]][near].append(row["other"])
    return [by_path[path] for path in paths if path in by_path]


def key_of(key):
    """The item's path in a key of `CODE`, as the search spells it: the map's name first."""
    return key.split("\0\x01")[1]

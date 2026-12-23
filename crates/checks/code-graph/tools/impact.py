#!/usr/bin/env python3
"""Asks a code graph what a change of an item may affect.

    impact.py <http address of a node> <name> [--file <part of its path>] [--deep <edges>] [--namespace <name>]

Everything it knows it asks in GQL. A step back along the edges is one part of
a query, and `NEXT` hands the items it came to, each once with its fewest edges
away, to the next part. To ask for the walks of `{1,n}` edges instead would
follow every way there is to each item, and there are far more of those.

A part groups by the item rather than say `RETURN DISTINCT`: before a `NEXT`,
the planner of today keeps repeats there.
"""
import argparse
import json
import time
import urllib.error
import urllib.request

LEADING = "CALLS|USES|MAY_RUN"


def ask(address, namespace, query, **parameters):
    """The rows of `query`, and the seconds it took."""
    body = json.dumps({"query": query, "parameters": parameters}).encode()
    asked = urllib.request.Request(f"http://{address}/{namespace}/_gql", data=body, method="POST")
    began = time.perf_counter()
    try:
        with urllib.request.urlopen(asked) as answered:
            rows = json.load(answered)["rows"]
    except urllib.error.HTTPError as error:
        raise SystemExit(f"{error.code}: {error.read().decode()}\n{query}") from None
    return rows, time.perf_counter() - began


def back(deep):
    """The query for all that leads to an item in at most `deep` edges."""
    parts = [f"MATCH p = (x0 {{path: $path}})<-[:{LEADING}]-{{0,1}}(x1) RETURN x1, min(path_length(p)) AS d1 GROUP BY x1"]
    parts += [
        f"MATCH p = (x{n})<-[:{LEADING}]-{{0,1}}(x{n + 1}) "
        f"RETURN x{n + 1}, min(d{n} + path_length(p)) AS d{n + 1} GROUP BY x{n + 1}"
        for n in range(1, deep)
    ]
    x, d = f"x{deep}", f"d{deep}"
    parts.append(f"FILTER {d} > 0 RETURN {d}, {x} IS LABELED Test, {x}.path, {x}.file, {x}.line ORDER BY {d}, {x}.path")
    return " NEXT ".join(parts)


def main():
    options = argparse.ArgumentParser()
    options.add_argument("address")
    options.add_argument("name")
    options.add_argument("--file", default="")
    options.add_argument("--deep", type=int, default=3)
    options.add_argument("--show", type=int, default=40)
    options.add_argument("--namespace", default="default")
    options = options.parse_args()
    rows, took = ask(
        options.address, options.namespace,
        "MATCH (x) WHERE x.name = $name RETURN x.path, x.file, x.line", name=options.name,
    )
    rows = [row for row in rows if options.file in row[1]]
    print(f"{len(rows)} named {options.name} ({took * 1000:.0f} ms)")
    for path, file, line in rows:
        found, took = ask(options.address, options.namespace, back(options.deep), path=path)
        tests = sum(is_test for _, is_test, *_ in found)
        print(f"\n{path}  {file}:{line}")
        print(f"  {len(found)} items may feel it, {tests} of them tests ({took * 1000:.0f} ms)")
        for away, is_test, path, file, line in found[: options.show]:
            print(f"  {away} {'test ' if is_test else ''}{path}  {file}:{line}")
        if len(found) > options.show:
            print(f"  and {len(found) - options.show} more")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A repository's code as a graph in Oleaph DB: what a change may affect, and where code is.

    codegraph.py sync < graph.jsonl          make the graph what extract.py wrote
    codegraph.py affects <name> [--file <part of its path>] [--deep <edges>]
    codegraph.py changed <repository> [--until <commit>] [--deep <edges>]
    codegraph.py tests <repository> [--until <commit>] [--took <log>] [--seconds <n>]
                                             the arguments for `cargo nextest run` to
                                             run what a change calls for, one a line
    codegraph.py find <words...>             items by words, with what is next to them
    codegraph.py serve <repository>          the same as tools for an AI, over MCP

`changed` compares with the commit the graph was made of, so the graph need not
be made again for each edit.
"""

import argparse
import asyncio
import sys
import time

import graph
import likely
import nextest
import oleaph


# How many edges back it looks: tests that a change broke were as far away.
DEEP = 12


def options():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--key-dir", required=True, help="where the client's secret key is"
    )
    parser.add_argument(
        "--peer", required=True, action="append", help="<n>=<addr>,<key> of a node"
    )
    parser.add_argument("--namespace", default="default")
    parser.add_argument(
        "--http", default="127.0.0.1:8080", help="a node's HTTP address, for `find`"
    )
    doing = parser.add_subparsers(dest="doing", required=True)
    doing.add_parser("sync")
    affects = doing.add_parser("affects")
    affects.add_argument("name")
    affects.add_argument("--file", default="")
    changed = doing.add_parser("changed")
    changed.add_argument("repository")
    changed.add_argument("--until")
    tests = doing.add_parser("tests")
    tests.add_argument("repository")
    tests.add_argument("--until")
    tests.add_argument(
        "--took", type=argparse.FileType(errors="replace"), help="what nextest printed"
    )
    tests.add_argument(
        "--seconds", type=float, default=120, help="how long they may take on one core"
    )
    tests.add_argument("--deep", type=int, default=DEEP)
    for asking in (affects, changed):
        asking.add_argument("--deep", type=int, default=DEEP)
        asking.add_argument("--most", type=int, default=40)
    find = doing.add_parser("find")
    find.add_argument("words", nargs="+")
    find.add_argument("--most", type=int, default=5)
    serve = doing.add_parser("serve")
    serve.add_argument("repository")
    return parser.parse_args()


def told(rows, most):
    """What may be affected, in lines: tests first, as they are what to run."""
    tests = [row for row in rows if row["is_test"]]
    others = [row for row in rows if not row["is_test"]]
    lines = []
    for title, some in (("tests", tests), ("other items", others)):
        lines.append(f"{len(some)} {title} may be affected, the likeliest first:")
        lines += [
            f"  {row['away']} {row['path']}  {row['file']}:{row['line']}"
            for row in some[:most]
        ]
        if len(some) > most:
            lines.append(f"  and {len(some) - most} more")
    return "\n".join(lines)


def places(rows, most):
    lines = [f"  {row['path']}  {row['file']}:{row['line']}" for row in rows[:most]]
    return "\n".join(
        lines + ([f"  and {len(rows) - most} more"] if len(rows) > most else [])
    )


async def affects(db, name, file, deep, most):
    items = await graph.named(db, name, file)
    if not items:
        return f"no item is called {name}"
    rows = await likely.affected(db, items, deep)
    return f"{len(items)} items are called {name}:\n{places(items, most)}\n{told(rows, most)}"


async def changes(db, repository, until, deep, most):
    items = await graph.changed(db, repository, until)
    if not items:
        return "no item that the graph knows has changed"
    rows = await likely.affected(db, items, deep)
    return f"{len(items)} items changed:\n{places(items, most)}\n{told(rows, most)}"


async def tests(db, given):
    items = await graph.changed(db, given.repository, given.until)
    rows = await likely.affected(db, items, given.deep) if items else []
    some = nextest.fitting(
        [row for row in rows if row["is_test"]],
        nextest.taken(given.took or ()),
        given.seconds,
    )
    return "\n".join(nextest.arguments(some)) if some else ""


async def finds(db, http, namespace, words, most):
    lines = []
    for row in await graph.found(db, http, namespace, words, most):
        lines.append(f"{row['path']}  {row['file']}:{row['line']}")
        for title, near in (("used by", row["callers"]), ("uses", row["callees"])):
            if near:
                more = f" and {len(near) - 5} more" if len(near) > 5 else ""
                lines.append(f"  {title}: {', '.join(sorted(near)[:5])}{more}")
    return "\n".join(lines) or "nothing found"


async def serve(db, given):
    from mcp.server.mcpserver import MCPServer

    server = MCPServer("code-graph")

    @server.tool()
    async def affected_by(
        name: str, file: str = "", deep: int = DEEP, most: int = 30
    ) -> str:
        """What a change of a function, type, trait or constant may affect, by its name: tests to
        run and other items, the likeliest first. `file` keeps to files whose path has it in it.
        Each comes with its fewest edges away. A test that breaks may be many edges away: run
        some twenty of the first, not only the near ones."""
        return await affects(db, name, file, deep, most)

    @server.tool()
    async def affected_by_my_changes(deep: int = DEEP, most: int = 30) -> str:
        """What the changes in the working tree may affect: tests to run first, the likeliest first."""
        return await changes(db, given.repository, None, deep, most)

    @server.tool()
    async def find_code(words: str, most: int = 5) -> str:
        """Functions, types and constants whose code or comments match words, each with what uses
        it and what it uses."""
        return await finds(db, given.http, given.namespace, words, most)

    await server.run_stdio_async()


async def main():
    given = options()
    async with oleaph.connect(key_dir=given.key_dir, peers=given.peer) as cluster:
        db = await cluster.namespace(given.namespace)
        began = time.perf_counter()
        match given.doing:
            case "sync":
                done = await graph.sync(db, sys.stdin)
                print(", ".join(f"{count} {what}" for what, count in done.items()))
            case "affects":
                print(await affects(db, given.name, given.file, given.deep, given.most))
            case "changed":
                print(
                    await changes(
                        db, given.repository, given.until, given.deep, given.most
                    )
                )
            case "tests":
                if asked := await tests(db, given):
                    print(asked)
            case "find":
                print(
                    await finds(
                        db,
                        given.http,
                        given.namespace,
                        " ".join(given.words),
                        given.most,
                    )
                )
            case "serve":
                await serve(db, given)
        print(f"{time.perf_counter() - began:.2f} s", file=sys.stderr)


asyncio.run(main())

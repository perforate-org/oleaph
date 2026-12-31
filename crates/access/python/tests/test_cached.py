import asyncio
from time import monotonic

import pytest

from oleaph import Map, Space, Transaction, errors, t

from .node import Node, opened

users = Map("cached-users", t.text, t.text)
counts = Map("cached-counts", t.text, t.i64)

both = pytest.mark.parametrize("name", ["default", "ledger"])


async def copied(db: Space, key: str, value: str) -> None:
    """Waits until there is a copy of ``value``, which ``key`` holds.

    What was written just before may be read and not copied: its write may not
    have settled yet.
    """
    began = monotonic()
    is_there = False
    while not is_there:
        assert monotonic() - began < 5
        read = asyncio.create_task(db.cached.get(users, key))
        # A copy is there within the turn of the event loop that asks for it.
        await asyncio.sleep(0)
        is_there = read.done()
        assert await read == value


@both
async def test_a_copy_is_there_until_somebody_else_writes(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db, opened(node, name) as elsewhere:
        await elsewhere.put(users, "alice", "a")
        assert await db.cached.get_many(users, ["alice", "bob"]) == ["a", None]
        await copied(db, "alice", "a")
        await elsewhere.put(users, "alice", "b")
        began = monotonic()
        while await db.cached.get(users, "alice") != "b":
            assert monotonic() - began < 5
            await asyncio.sleep(0.001)


@both
async def test_a_program_reads_what_it_wrote(node: Node, name: str) -> None:
    async with opened(node, name) as db:

        def write(tx: Transaction) -> None:
            tx.put(counts, "n", count + 200)

        for count in range(20):
            await db.put(counts, "n", count)
            assert await db.cached.get(counts, "n") == count
            await db.update(counts, "n", lambda held: (held or 0) + 100)
            assert await db.cached.get(counts, "n") == count + 100
            await db.transact(write)
            assert await db.cached.get(counts, "n") == count + 200


async def test_nothing_is_read_once_the_cluster_is_closed(node: Node) -> None:
    async with opened(node, "default") as db:
        await db.cached.get(users, "alice")
    with pytest.raises(errors.ClosedError):
        await db.cached.get(users, "alice")

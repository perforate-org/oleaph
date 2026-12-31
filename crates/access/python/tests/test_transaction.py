import asyncio
from datetime import timedelta

import pytest

from oleaph import Batch, Map, NodeId, OleaphError, Transaction, t

from .node import Node, opened, until

# The first and the last of these lie on two shards of `default`.
accounts = Map("accounts", t.text, t.i64)
bookings = Map("bookings", t.tuple(t.text, t.text), t.bool)
vaults = Map("vaults", t.text, t.i64)
orders = Map("orders", t.node_id, t.text)

both = pytest.mark.parametrize("name", ["default", "ledger"])


@both
async def test_transfers_made_at_once_lose_nothing(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        await db.put(accounts, "alice", 100)

        async def pay(tx: Transaction) -> int:
            source, target = await asyncio.gather(
                tx.get(accounts, "alice"), tx.get(vaults, "bob")
            )
            tx.put(accounts, "alice", (source or 0) - 10)
            tx.put(vaults, "bob", (target or 0) + 10)
            return (target or 0) + 10

        paid = await asyncio.gather(*[db.transact(pay) for _ in range(5)])
        assert sorted(paid) == [10, 20, 30, 40, 50]
        assert await db.get(accounts, "alice") == 50
        assert await db.get(vaults, "bob") == 50


@both
async def test_it_reads_what_it_wrote_and_others_do_once_it_returned(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        await db.put(accounts, "carol", 1)

        async def move(tx: Transaction) -> None:
            before = asyncio.ensure_future(tx.get_many(accounts, ["carol", "dave"]))
            await asyncio.sleep(0)
            tx.put(accounts, "dave", 2)
            tx.delete(accounts, "carol")
            assert await before == [1, None], "asked before it wrote"
            assert await tx.get_many(accounts, ["dave", "carol"]) == [2, None]
            last = await tx.range(
                accounts, ge="carol", le="dave", reverse=True, limit=1
            )
            assert last == [("dave", 2)]
            assert await tx.range(accounts, limit=0) == []
            assert await db.get(accounts, "dave") is None, "not yet"

        await db.transact(move)
        assert await db.get_many(accounts, ["carol", "dave"]) == [None, 2]
        # Without a read, it is one write.
        await db.transact(lambda tx: tx.delete(accounts, "dave"))
        assert await db.get(accounts, "dave") is None
        assert await db.transact(lambda _: 7) == 7


@both
async def test_one_that_raises_writes_nothing(node: Node, name: str) -> None:
    async with opened(node, name) as db:

        async def fail(tx: Transaction) -> None:
            tx.put(vaults, "erin", 1)
            await tx.get(accounts, "erin")
            raise ValueError("not enough")

        with pytest.raises(ValueError, match="not enough"):
            await db.transact(fail)
        assert await db.get(vaults, "erin") is None


@both
async def test_values_that_expire_are_read_and_written_on_both_shards(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        brief = timedelta(seconds=2)
        batch = Batch().put(accounts, "heidi", 5, expires_in=brief)
        await db.write(batch.put(vaults, "heidi", 1))

        async def move(tx: Transaction) -> int:
            source, target = await asyncio.gather(
                tx.get(accounts, "heidi"), tx.get(vaults, "heidi")
            )
            total = (source or 0) + (target or 0)
            tx.put(accounts, "heidi", 0)
            tx.put(vaults, "heidi", total, expires_in=brief)
            return total

        assert await db.transact(move) == 6
        assert await db.get(vaults, "heidi") == 6

        async def gone() -> bool:
            return await db.get(vaults, "heidi") is None

        await until(gone)
        assert await db.get(accounts, "heidi") == 0, "it lasts now"


@both
async def test_a_key_added_to_a_range_that_was_read_counts_as_a_change(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:

        async def book(who: str) -> bool:
            async def run(tx: Transaction) -> bool:
                taken = await tx.range(bookings, prefix=("room",))
                if not taken:
                    tx.put(bookings, ("room", who), value=True)
                return not taken

            return await db.transact(run)

        booked = await asyncio.gather(*map(book, ["alice", "bob", "carol"]))
        assert sorted(booked) == [False, False, True]
        assert len(await db.range(bookings, prefix=("room",))) == 1


@both
async def test_it_runs_again_when_what_it_read_changed(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        runs: list[int | None] = []

        async def copy(tx: Transaction) -> None:
            held = await tx.get(accounts, "frank")
            runs.append(held)
            if len(runs) == 1:
                await db.put(accounts, "frank", 5)
            tx.put(vaults, "frank", held or 0)

        await db.transact(copy)
        assert runs == [None, 5]
        assert await db.get(vaults, "frank") == 5


async def test_what_it_raised_over_values_that_never_stood_together_is_not_told(
    node: Node,
) -> None:
    async with opened(node) as db:

        async def both_to(value: int) -> None:
            def run(tx: Transaction) -> None:
                tx.put(accounts, "grace", value)
                tx.put(vaults, "grace", value)

            await db.transact(run)

        await both_to(1)
        runs = 0

        async def same(tx: Transaction) -> int | None:
            nonlocal runs
            runs += 1
            one = await tx.get(accounts, "grace")
            if runs == 1:
                await both_to(2)
            other = await tx.get(vaults, "grace")
            if one != other:
                raise ValueError("they differ")
            return one

        assert await db.transact(same) == 2
        assert runs == 2


async def test_it_is_over_once_its_function_returned(node: Node) -> None:
    async with opened(node) as db:
        kept: list[Transaction] = []

        async def keep(tx: Transaction) -> None:
            kept.append(tx)
            await tx.get(accounts, "alice")

        await db.transact(keep)
        with pytest.raises(RuntimeError, match="has ended"):
            kept[0].put(accounts, "alice", 0)
        with pytest.raises(RuntimeError, match="has ended"):
            await kept[0].get(accounts, "alice")


async def test_what_takes_too_long_is_given_up(node: Node) -> None:
    async with opened(node) as db:

        async def slow(tx: Transaction) -> None:
            tx.put(accounts, "late", 1)
            await tx.get(accounts, "late")
            await asyncio.sleep(1)

        with pytest.raises(TimeoutError):
            async with asyncio.timeout(0.05):
                await db.transact(slow)
        assert await db.get(accounts, "late") is None

        for call in (db.gql("MATCH (n) RETURN n"), db.range(accounts)):
            task = asyncio.ensure_future(call)
            await asyncio.sleep(0)
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
        assert await db.get(accounts, "late") is None, "the rest goes on"


@both
async def test_its_graph_and_its_keys_change_as_one(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        made: list[NodeId] = []

        async def order(tx: Transaction, by: str) -> None:
            tx.put(accounts, "ivan", 1)
            id = await tx.graph.add_node(["Order"], {"of": by})
            made.append(id)
            tx.put(orders, id, "tea")
            found = await tx.gql(
                "MATCH (o:Order {of: $of}) RETURN ELEMENT_ID(o) AS id", of=by
            )
            assert found.rows == [{"id": id}]
            assert await tx.get(orders, id) == "tea"
            assert await db.graph.get_node(id) is None, "not yet"

        async def fail(tx: Transaction) -> None:
            await order(tx, "judy")
            raise RuntimeError

        await db.transact(lambda tx: order(tx, "ivan"))
        with pytest.raises(RuntimeError):
            await db.transact(fail)
        kept, gone = made
        held = await db.graph.get_node(kept)
        assert held is not None
        assert held.properties == {"of": "ivan"}
        assert await db.graph.get_node(gone) is None
        assert await db.get_many(orders, [kept, gone]) == ["tea", None]


@both
async def test_a_query_that_fails_changes_nothing_and_others_go_on(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:

        async def keep(tx: Transaction) -> None:
            id = await tx.graph.add_node(["Kept"])
            with pytest.raises(OleaphError):
                await tx.gql("MATCH (k:Kept) SET k.n = 1 / 0")
            counted = await tx.sql("SELECT COUNT(*) AS n FROM kept WHERE 1 = $1", 1)
            assert counted.rows == [{"n": 1}]
            await tx.graph.set_properties(id, {"n": 2})

        await db.transact(keep)
        result = await db.gql("MATCH (k:Kept) RETURN k.n AS n")
        assert result.rows == [{"n": 2}]


@both
async def test_what_it_read_of_the_graph_is_what_it_writes_keys_by(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:

        async def seat(tx: Transaction) -> object:
            result = await tx.gql("MATCH (s:Seat) RETURN COUNT(*) AS n")
            taken = result.rows[0]["n"]
            assert isinstance(taken, int)
            tx.put(accounts, "seats", taken + 1)
            await tx.graph.add_node(["Seat"])
            return taken

        taken = await asyncio.gather(*[db.transact(seat) for _ in range(4)])
        assert {*taken} == {0, 1, 2, 3}
        assert await db.get(accounts, "seats") == 4

import asyncio

import pytest

from oleaph import (
    Batch,
    Cluster,
    Guarded,
    Map,
    Namespace,
    connect,
    errors,
    keys,
    values,
)

from .node import Node, opened, until

scores = Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64)
notes = Map.named("notes", keys.text, values.text)
everything = Map.whole(keys.raw, values.bytes)

both = pytest.mark.parametrize("name", ["default", "ledger"])


@both
async def test_maps_read_back_what_a_batch_wrote(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        batch = (
            Batch()
            .put(scores, ("alice", 1), 120)
            .put(scores, ("alice", 2), -5)
            .put(scores, ("bob", 1), 7)
        )
        assert len(batch) == 3
        await db.write(batch)
        assert await db.get(scores, ("alice", 1)) == 120
        assert await db.get(scores, ("carol", 1)) is None
        asked = [("bob", 1), ("carol", 1), ("alice", 2)]
        assert await db.get_all(scores, asked) == [7, None, -5]
        alice = [(("alice", 1), 120), (("alice", 2), -5)]
        assert await db.range(scores, ge=("alice", 0), lt=("bob", 0)) == alice
        paged = db.entries(scores, gt=("alice", 0), le=("alice", 2))
        assert [entry async for entry in paged] == alice
        assert await db.range(scores, ge=("b", 0), lt=("a", 0)) == []
        assert [entry async for entry in db.entries(scores, lt=("", 0))] == []
        await db.write(Batch().remove(scores, ("alice", 1)))
        assert await db.get(scores, ("alice", 1)) is None


@both
async def test_a_condition_that_does_not_hold_writes_nothing(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        key = ("dave", 1)
        await db.run(Guarded().insert(scores, key, 10))
        with pytest.raises(errors.Taken):
            await db.run(Guarded().put(notes, "dave", "twice").insert(scores, key, 99))
        assert await db.get(notes, "dave") is None
        within = range(101)
        await db.run(Guarded().add_within(scores, key, -10, within))
        with pytest.raises(errors.OutOfBounds):
            await db.run(Guarded().add_within(scores, key, -1, within))
        await db.run(Guarded().add(scores, key, 3))
        assert await db.get(scores, key) == 3
        await db.write(Batch().put(notes, "word", "no number"))
        words = Map.named("notes", keys.text, values.i64)
        with pytest.raises(errors.NotAnInteger):
            await db.run(Guarded().add(words, "word", 1))


@both
async def test_changes_made_at_once_all_count(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        key = ("erin", 1)

        async def raised(held: int | None) -> int:
            # Another service may be asked meanwhile.
            await asyncio.sleep(0.001)
            return (held or 0) + 1

        changes = [db.change(scores, key, raised) for _ in range(5)]
        assert sorted(filter(None, await asyncio.gather(*changes))) == [1, 2, 3, 4, 5]
        assert await db.change(scores, key, lambda held: held) == 5
        assert await db.change(scores, key, lambda _: None) is None
        assert await db.get(scores, key) is None
        assert await db.change(scores, key, lambda held: held) is None


async def test_a_batch_and_a_range_span_the_shards_a_guarded_batch_does_not(
    node: Node,
) -> None:
    async with opened(node) as db:
        low, high = b"b-low", b"y-high"
        await db.write(Batch().put(everything, low, b"1").put(everything, high, b"2"))
        assert await db.get_all(everything, [high, low]) == [b"2", b"1"]
        read = await db.range(everything, ge=low, le=high)
        assert (read[0], read[-1]) == ((low, b"1"), (high, b"2"))
        paged = db.entries(everything, ge=low, le=high)
        assert [entry async for entry in paged] == read
        with pytest.raises(errors.Scattered):
            await db.run(Guarded().remove(everything, low).remove(everything, high))


async def test_entries_come_a_page_at_a_time_however_many_there_are(node: Node) -> None:
    pages = Map.named("pages", keys.u32, values.bytes)
    body = bytes(100_000)
    async with opened(node) as db:
        for first in range(0, 30, 10):
            batch = Batch()
            for at in range(first, first + 10):
                batch.put(pages, at, body)
            await db.write(batch)
        seen = [(at, len(held)) async for at, held in db.entries(pages)]
        assert seen == [(at, len(body)) for at in range(30)]


async def test_many_calls_at_once_are_each_answered_their_own(node: Node) -> None:
    numbers = Map.named("numbers", keys.u32, values.i64)
    async with opened(node) as db:
        writes = [db.write(Batch().put(numbers, at, at)) for at in range(300)]
        await asyncio.gather(*writes)
        reads = [db.get(numbers, at) for at in range(301)]
        assert await asyncio.gather(*reads) == [*range(300), None]


async def test_a_namespace_made_after_the_client_joined_is_found(node: Node) -> None:
    async with await node.connect() as cluster:
        node.ask("namespace later cft", "ok")
        later = await cluster.namespace("later")
        await later.write(Batch().put(notes, "first", "here"))
        assert await later.get(notes, "first") == "here"
        assert await (await cluster.namespace()).get(notes, "first") is None


async def test_a_call_given_up_leaves_the_others_be(node: Node) -> None:
    async with opened(node) as db:
        key = b"n-given-up"
        for _ in range(20):
            given_up = asyncio.ensure_future(
                db.write(Batch().put(everything, key, b"1"))
            )
            await asyncio.sleep(0)
            given_up.cancel()
            await db.get(everything, key)
            with pytest.raises(asyncio.CancelledError):
                await given_up

        async def written() -> bool:
            return await db.get(everything, key) == b"1"

        await until(written)


async def test_what_cannot_be_reached_says_why(node: Node) -> None:
    peers = [node.peer]
    async with await node.connect() as cluster:
        with pytest.raises(errors.NoNamespace) as failure:
            await cluster.namespace("nowhere")
        assert failure.value.code == "no-namespace"
        assert "nowhere" in str(failure.value)
        with pytest.raises(errors.Invalid):
            await cluster.namespace("no name")
    with pytest.raises(errors.Invalid, match="nobody: not a peer"):
        await connect(node.client, peers=["nobody"])
    with pytest.raises(errors.Invalid):
        await connect(node.client, peers=peers, charters=["/none"])
    async with await connect(node.client, peers=peers) as cluster:
        # The node records the namespaces of its charters soon after it starts.
        async def recorded() -> bool:
            try:
                await cluster.namespace("ledger")
            except errors.Unanchored:
                return True
            except errors.NoNamespace:
                return False
            raise AssertionError

        await until(recorded)


async def test_a_cluster_left_ends_what_is_under_way_and_takes_no_more(
    node: Node,
) -> None:
    cluster = await node.connect()
    db = await cluster.namespace()
    begun = asyncio.gather(*[db.get(everything, b"started") for _ in range(10)])
    await asyncio.sleep(0)
    cluster.close()
    cluster.close()
    assert await begun == [b"yes"] * 10
    for _ in range(2):
        with pytest.raises(errors.Closed):
            await db.get(everything, b"started")
    with pytest.raises(errors.Closed):
        await cluster.namespace()


def test_a_cluster_answers_on_its_own_event_loop_alone(node: Node) -> None:
    async def joined() -> tuple[Cluster, Namespace]:
        cluster = await node.connect()
        return cluster, await cluster.namespace()

    async def read(db: Namespace) -> None:
        with pytest.raises(RuntimeError):
            await db.get(everything, b"started")

    # Its loop is closed while it is still joined: nothing hangs or crashes.
    cluster, db = asyncio.run(joined())
    asyncio.run(read(db))
    del cluster, db
    with pytest.raises(RuntimeError, match="no running event loop"):
        node.connect().send(None)


def test_a_counter_is_what_can_be_added_to() -> None:
    with pytest.raises(OverflowError):
        Guarded().add(scores, ("a", 1), 1 << 63)
    for nothing in (range(0), range(0, 10, 2)):
        with pytest.raises(ValueError, match="is no bounds"):
            Guarded().add_within(scores, ("a", 1), 1, nothing)
    unsigned = Map.whole(keys.raw, values.u64)
    with pytest.raises(TypeError):
        Guarded().add(unsigned, b"a", 1)

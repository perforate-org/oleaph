import asyncio
from pathlib import Path

import pytest

from oleaph import (
    DELETE,
    Batch,
    Cluster,
    Map,
    Space,
    client_key,
    connect,
    errors,
    t,
)

from .node import Node, opened, until

scores = Map("scores", t.tuple(t.text, t.u32), t.i64)
notes = Map("notes", t.text, t.text)
everything = Map.whole(t.raw, t.bytes)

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
        assert await db.get_many(scores, asked) == [7, None, -5]
        alice = [(("alice", 1), 120), (("alice", 2), -5)]
        assert await db.range(scores, ge=("alice", 0), lt=("bob", 0)) == alice
        assert await db.range(scores, prefix=("alice",)) == alice
        paged = db.scan(scores, gt=("alice", 0), le=("alice", 2))
        assert [entry async for entry in paged] == alice
        assert await db.range(scores, ge=("b", 0), lt=("a", 0)) == []
        last = await db.range(scores, reverse=True, limit=2)
        assert last == [(("bob", 1), 7), (("alice", 2), -5)]
        assert await db.range(scores, prefix=("alice",), limit=1) == alice[:1]
        assert [entry async for entry in db.scan(scores, limit=1)] == alice[:1]
        assert await db.range(scores, limit=0) == []
        with pytest.raises(ValueError, match="less than zero"):
            await db.range(scores, limit=-1)
        assert [entry async for entry in db.scan(scores, lt=("", 0))] == []
        await db.write(Batch().delete(scores, ("alice", 1)))
        assert await db.get(scores, ("alice", 1)) is None


@both
async def test_one_key_is_written_without_a_batch(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        await db.put(notes, "one", "first")
        await db.put(notes, "one", "second")
        assert await db.get(notes, "one") == "second"
        with pytest.raises(errors.AlreadyExistsError):
            await db.insert(notes, "one", "third")
        await db.delete(notes, "one")
        await db.delete(notes, "one")
        await db.insert(notes, "one", "third")
        assert await db.get(notes, "one") == "third"


@both
async def test_a_sum_stays_where_it_is_told_to_and_is_returned(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        key = ("dave", 1)
        assert await db.add(scores, key, 10) == 10
        assert await db.add(scores, key, -10, min=0, max=100) == 0
        with pytest.raises(errors.OutOfRangeError):
            await db.add(scores, key, -1, min=0)
        assert await db.add(scores, key, -1) == -1
        with pytest.raises(errors.OutOfRangeError):
            await db.add(scores, key, -(1 << 63))
        visits = Map("visits", t.text, t.u8)
        assert await db.add(visits, "home", 255) == 255
        with pytest.raises(errors.OutOfRangeError):
            await db.add(visits, "home", 1)
        await db.put(notes, "word", "no number")
        words = Map("notes", t.text, t.i64)
        with pytest.raises(errors.NotAnIntegerError):
            await db.add(words, "word", 1)


@both
async def test_a_condition_that_does_not_hold_writes_nothing(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        key = ("frank", 1)
        await db.write(Batch().insert(scores, key, 10).add(scores, key, 5))
        assert await db.get(scores, key) == 15
        with pytest.raises(errors.AlreadyExistsError):
            await db.write(Batch().put(notes, "frank", "2").insert(scores, key, 99))
        assert await db.get(notes, "frank") is None


@both
async def test_updates_made_at_once_all_count(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        key = ("erin", 1)

        async def raised(held: int | None) -> int:
            # Another service may be asked meanwhile.
            await asyncio.sleep(0.001)
            return (held or 0) + 1

        updates = [db.update(scores, key, raised) for _ in range(5)]
        assert sorted(filter(None, await asyncio.gather(*updates))) == [1, 2, 3, 4, 5]
        assert await db.update(scores, key, lambda held: held) == 5
        with pytest.raises(TypeError, match="return the value to keep"):
            await db.update(scores, key, lambda _: None)
        assert await db.get(scores, key) == 5
        assert await db.update(scores, key, lambda _: DELETE) is None
        assert await db.get(scores, key) is None
        assert await db.update(scores, key, lambda held: held) is None
        assert await db.update(scores, key, lambda _: DELETE) is None


async def test_a_batch_and_a_range_span_the_shards_one_with_a_condition_does_not(
    node: Node,
) -> None:
    async with opened(node) as db:
        low, high = b"b-low", b"y-high"
        await db.write(Batch().put(everything, low, b"1").put(everything, high, b"2"))
        assert await db.get_many(everything, [high, low]) == [b"2", b"1"]
        read = await db.range(everything, ge=low, le=high)
        assert (read[0], read[-1]) == ((low, b"1"), (high, b"2"))
        paged = db.scan(everything, ge=low, le=high)
        assert [entry async for entry in paged] == read
        with pytest.raises(errors.CrossShardError):
            await db.write(
                Batch().delete(everything, low).insert(everything, high, b"")
            )


async def test_a_scan_comes_a_page_at_a_time_however_many_there_are(node: Node) -> None:
    pages = Map("pages", t.u32, t.bytes)
    body = bytes(100_000)
    async with opened(node) as db:
        for first in range(0, 30, 10):
            batch = Batch()
            for at in range(first, first + 10):
                batch.put(pages, at, body)
            await db.write(batch)
        seen = [(at, len(held)) async for at, held in db.scan(pages)]
        assert seen == [(at, len(body)) for at in range(30)]
        back = [at async for at, _ in db.scan(pages, reverse=True, limit=25)]
        assert back == [*range(29, 4, -1)]


async def test_many_calls_at_once_are_each_answered_their_own(node: Node) -> None:
    numbers = Map("numbers", t.u32, t.i64)
    async with opened(node) as db:
        writes = [db.put(numbers, at, at) for at in range(300)]
        await asyncio.gather(*writes)
        reads = [db.get(numbers, at) for at in range(301)]
        assert await asyncio.gather(*reads) == [*range(300), None]


async def test_a_space_made_after_the_client_joined_is_found(node: Node) -> None:
    async with node.connect() as cluster:
        node.ask("space later cft", "ok")
        later = await cluster.space("later")
        await later.put(notes, "first", "here")
        assert await later.get(notes, "first") == "here"
        assert await (await cluster.space()).get(notes, "first") is None


async def test_a_call_given_up_leaves_the_others_be(node: Node) -> None:
    async with opened(node) as db:
        key = b"n-given-up"
        for _ in range(20):
            given_up = asyncio.ensure_future(db.put(everything, key, b"1"))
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
    async with node.connect() as cluster:
        with pytest.raises(errors.SpaceNotFoundError) as failure:
            await cluster.space("nowhere")
        assert failure.value.code == "space-not-found"
        assert "nowhere" in str(failure.value)
        with pytest.raises(errors.InvalidArgumentError):
            await cluster.space("no name")
    form = "`nobody` is not a peer: a peer is `<id>=<addr>,<key>`"
    with pytest.raises(errors.InvalidArgumentError, match=form):
        await connect(key_dir=node.client, peers=["nobody"])
    with pytest.raises(errors.InvalidArgumentError, match="no peer was given"):
        await connect(key_dir=node.client)
    with pytest.raises(errors.InvalidArgumentError):
        await connect(key_dir=node.client, peers=peers, charters=["/none"])
    async with connect(key_dir=node.client, peers=peers) as cluster:
        # The node records the spaces of its charters soon after it starts.
        async def recorded() -> bool:
            try:
                await cluster.space("ledger")
            except errors.MissingCharterError:
                return True
            except errors.SpaceNotFoundError:
                return False
            raise AssertionError

        await until(recorded)


async def test_a_node_that_does_not_go_by_the_keys_given_says_so(
    node: Node, tmp_path: Path
) -> None:
    turned = pytest.raises(
        errors.UnauthenticatedError,
        match=r"^node 1 at .* does not let this client's key in$",
    )
    with turned:
        await connect(key_dir=tmp_path, peers=[node.peer])
    # A client that starts from a charter hears of it once it reads.
    chartered = connect(key_dir=tmp_path, peers=[node.peer], charters=[node.charter])
    async with chartered as cluster:
        space = await cluster.space("ledger")
        with turned:
            await space.get(notes, "one")
    address = node.peer.split(",")[0]
    other = f"{address},{client_key(node.client)}"
    with pytest.raises(errors.UnauthenticatedError, match="another key"):
        await connect(key_dir=node.client, peers=[other])


async def test_a_cluster_left_ends_what_is_under_way_and_takes_no_more(
    node: Node,
) -> None:
    cluster = await node.connect()
    db = await cluster.space()
    begun = asyncio.gather(*[db.get(everything, b"started") for _ in range(10)])
    await asyncio.sleep(0)
    cluster.close()
    cluster.close()
    assert await begun == [b"yes"] * 10
    for _ in range(2):
        with pytest.raises(errors.ClosedError):
            await db.get(everything, b"started")
    with pytest.raises(errors.ClosedError):
        await cluster.space()


def test_a_cluster_answers_on_its_own_event_loop_alone(node: Node) -> None:
    async def joined() -> tuple[Cluster, Space]:
        cluster = await node.connect()
        return cluster, await cluster.space()

    async def read(db: Space) -> None:
        with pytest.raises(RuntimeError):
            await db.get(everything, b"started")

    # Its loop is closed while it is still joined: nothing hangs or crashes.
    cluster, db = asyncio.run(joined())
    asyncio.run(read(db))
    del cluster, db
    with pytest.raises(RuntimeError, match="no running event loop"):
        next(node.connect().__await__())


async def test_a_cluster_joined_stays_until_it_is_closed(node: Node) -> None:
    cluster = await node.connect()
    db = await cluster.space()
    assert await db.get(everything, b"started") == b"yes"
    cluster.close()


def test_a_sum_has_limits_that_a_shard_can_hold_it_to() -> None:
    counters = Map.whole(t.raw, t.i64)
    with pytest.raises(OverflowError):
        Batch().add(counters, b"a", 1 << 63)
    with pytest.raises(ValueError, match="nothing lies from 1 to 0"):
        Batch().add(counters, b"a", 1, min=1, max=0)
    with pytest.raises(TypeError):
        Batch().add(Map.whole(t.raw, t.json), b"a", 1)
    # A counter holds no more, whatever the map's type may.
    wide = Batch().add(Map.whole(t.raw, t.i128), b"a", 1)
    assert bytes(wide) == bytes(Batch().add(counters, b"a", 1))
    unsigned = Batch().add(Map.whole(t.raw, t.u64), b"a", 1)
    assert bytes(unsigned) == bytes(Batch().add(counters, b"a", 1, min=0))

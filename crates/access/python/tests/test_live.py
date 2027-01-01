import asyncio
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from oleaph import (
    Added,
    Batch,
    Changed,
    DecodeError,
    Live,
    Map,
    Modified,
    Removed,
    errors,
    principal_of,
    t,
)

from .node import Node, opened

scores = Map("live-scores", t.text, t.i64)
rooms = Map("live-rooms", t.text, t.text)

both = pytest.mark.parametrize("name", ["default", "ledger"])


def following[T](live: Live[T]) -> AsyncIterator[T]:
    return aiter(live)


@both
async def test_a_loop_is_told_each_answer_that_is_another(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        told: list[int | None] = []
        async for score in db.live.get(scores, "alice"):
            told.append(score)
            if score == 2:
                break
            await db.put(scores, "alice", (score or 0) + 1)
        assert told == [None, 1, 2]


@both
async def test_answers_told_together_are_of_one_moment(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        last = db.live.range(rooms, ge="b", reverse=True, limit=2)
        told = following(
            db.live.all(db.live.get_many(rooms, ["a", "z"]), db.live.all(last))
        )
        assert await anext(told) == ([None, None], ([],))
        batch = Batch().put(rooms, "a", "attic").put(rooms, "b", "bath")
        await db.write(batch.put(rooms, "z", "zoo"))
        lower = [("z", "zoo"), ("b", "bath")]
        assert await anext(told) == (["attic", "zoo"], (lower,))


@both
async def test_a_query_is_followed(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        query = "MATCH (o:LiveOrder) WHERE o.n > $n RETURN o.n AS n"
        told = following(db.live.gql(query, n=1))
        assert (await anext(told)).rows == []
        await db.gql("INSERT (:LiveOrder {n: 1}), (:LiveOrder {n: 2})")
        assert (await anext(told)).rows == [{"n": 2}]
        table = 'SELECT n FROM "LiveOrder" WHERE n > $1'
        assert (await anext(following(db.live.sql(table, 1)))).rows == [{"n": 2}]


async def test_a_slow_loop_is_told_the_newest_answer(node: Node) -> None:
    async with opened(node) as db:
        await db.put(scores, "bob", 0)
        pair = db.live.all(db.live.get(scores, "bob"), db.live.range(rooms, ge="zz"))
        told = following(pair)
        score, before = await anext(told)
        assert score == 0
        for changed in (1, 2, 3):
            await db.put(scores, "bob", changed)
        await asyncio.sleep(0.2)
        score, after = await anext(told)
        assert score == 3
        assert after is before


async def test_nothing_can_lie_in_an_empty_window(node: Node) -> None:
    async with opened(node) as db:
        live = db.live.range(rooms, ge="x", lt="a")
        assert await anext(following(live)) == []
        assert await anext(following(live)) == []
        with pytest.raises(ValueError, match="nothing to follow"):
            db.live.all()


async def test_a_user_follows_what_they_may_see(node: Node) -> None:
    async with opened(node) as db:
        await db.gql("INSERT (:LivePost {title: 'news'})")
        shown = db.for_user(principal_of("alice")).live
        query = "MATCH (p:LivePost) RETURN p.title AS title"
        ours, theirs = await anext(
            following(db.live.all(db.live.gql(query), shown.gql(query)))
        )
        assert len(ours.rows) == 1
        # Other tests grant too: at most what the program sees.
        assert len(theirs.rows) <= 1


async def test_a_question_that_has_no_answer_ends_the_loop(node: Node) -> None:
    async with opened(node) as db:
        for query in ("MATCH", "INSERT (:LiveOrder)"):
            with pytest.raises(errors.InvalidArgumentError):
                await anext(following(db.live.gql(query)))
        with pytest.raises(errors.QueryFailedError):
            await anext(following(db.live.sql("SELECT 1 / 0 AS x")))


async def test_a_loop_that_waits_is_cancelled_or_closed(node: Node) -> None:
    async with node.connect() as cluster:
        db = await cluster.space()
        told = following(db.live.get(rooms, "nobody"))
        await anext(told)
        with pytest.raises(TimeoutError):
            async with asyncio.timeout(0.05):
                await anext(told)

        told = following(db.live.get(rooms, "nobody"))
        await anext(told)
        waits = asyncio.ensure_future(anext(told))
        async with opened(node) as other:
            with pytest.raises(errors.InvalidArgumentError, match="one client"):
                await anext(following(other.live.all(db.live.get(rooms, "a"))))
        cluster.close()
        with pytest.raises(errors.ClosedError):
            await waits


@dataclass
class Cup:
    id: str
    n: int


@both
async def test_what_became_of_each_row_is_told(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        query = "MATCH (c:LiveCup) RETURN c.id AS id, c.n AS n ORDER BY n"
        cups = following(db.live.gql(query).into(Cup).changes("id"))
        assert await anext(cups) == Changed([], [])
        await db.gql("INSERT (:LiveCup {id: 'a', n: 1}), (:LiveCup {id: 'b', n: 2})")
        small, large = Cup("a", 1), Cup("b", 2)
        first = await anext(cups)
        assert first == Changed([small, large], [Added(small), Added(large)])
        await db.gql("MATCH (c:LiveCup) WHERE c.id = 'a' SET c.n = 9")
        second = await anext(cups)
        larger = Cup("a", 9)
        assert second == Changed([large, larger], [Modified(larger, small)])
        # What is as before is the same object.
        assert second.rows[0] is first.rows[1]
        await db.gql("MATCH (c:LiveCup) WHERE c.id = 'b' DELETE c")
        assert await anext(cups) == Changed([larger], [Removed(large)])


def shelf(name: str, score: int) -> tuple[str, int]:
    return f"shelf-{name}", score


@both
async def test_what_became_of_each_entry_is_told(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        told = following(db.live.range(scores, prefix="shelf").changes())
        assert await anext(told) == Changed([], [])
        await db.write(Batch().put(scores, "shelf-a", 1).put(scores, "shelf-b", 1))
        first, second = shelf("a", 1), shelf("b", 1)
        assert (await anext(told)).changes == [Added(first), Added(second)]
        await db.write(Batch().delete(scores, "shelf-a").put(scores, "shelf-b", 2))
        more = shelf("b", 2)
        changed = Changed([more], [Removed(first), Modified(more, second)])
        assert await anext(told) == changed


async def test_a_key_names_columns(node: Node) -> None:
    async with opened(node) as db:
        await db.gql("INSERT (:LiveJar {n: 1})")
        jars = db.live.gql("MATCH (j:LiveJar) RETURN j.n AS n")
        with pytest.raises(DecodeError, match="there is no id"):
            await anext(following(jars.changes("id")))
        pair = following(db.live.all(jars.changes(), db.live.get(scores, "jar")))
        await anext(pair)
        await db.put(scores, "jar", 1)
        assert (await anext(pair))[0] == Changed([{"n": 1}], [])
        await db.gql("MATCH (j:LiveJar) SET j.n = 3")
        # Nothing says that it is the same row.
        assert (await anext(pair))[0].changes == [Removed({"n": 1}), Added({"n": 3})]

import asyncio
from dataclasses import dataclass

import pytest

from oleaph import RowStream, Space, errors, principal_of

from .node import Node, opened

# More than come at once.
MANY = 5000

SORTED = "MATCH (i:StreamItem) RETURN i.n AS n, i.name AS name ORDER BY n"


@dataclass
class Item:
    n: int
    name: str


@dataclass
class Wrong:
    n: str


async def filled(db: Space) -> None:
    await db.gql("MATCH (i:StreamItem) DELETE i")
    item = "INSERT (:StreamItem {n: n, name: 'item ' || CAST(n AS STRING)})"
    await db.gql(f"FOR n IN $all {item}", all=[*range(MANY)])


async def all_of[T](rows: RowStream[T]) -> list[T]:
    return [row async for row in rows]


async def test_rows_come_in_order_all_of_one_moment(node: Node) -> None:
    async with opened(node, "default") as db:
        await filled(db)
        rows: list[object] = []
        async for row in db.stream.gql(SORTED):
            if not rows:
                await db.gql("INSERT (:StreamItem {n: -1, name: 'late'})")
            rows.append(row)
        assert rows == [{"n": n, "name": f"item {n}"} for n in range(MANY)]


async def test_rows_come_typed_and_as_often_as_asked_for(node: Node) -> None:
    async with opened(node, "default") as db:
        await filled(db)
        query = 'SELECT n, name FROM "StreamItem" WHERE n < $1 ORDER BY n'
        items = db.stream.sql(query, 2).into(Item)
        for _ in range(2):
            assert await all_of(items) == [Item(0, "item 0"), Item(1, "item 1")]
        with pytest.raises(errors.DecodeError):
            await all_of(db.stream.gql(SORTED).into(Wrong))
        assert await all_of(db.stream.gql("MATCH (n:Nothing) RETURN n")) == []


async def test_a_loop_ends_early(node: Node) -> None:
    async with opened(node, "default") as db:
        await filled(db)
        async for row in db.stream.gql(SORTED):
            if row["n"] == 10:
                break

        async def slow() -> None:
            async for _ in db.stream.gql(SORTED):
                await asyncio.sleep(0.01)

        with pytest.raises(TimeoutError):
            await asyncio.wait_for(slow(), 0.05)


async def test_what_cannot_be_asked_fails_as_the_loop_begins(node: Node) -> None:
    async with opened(node, "default") as db:
        for query in ["INSERT (:StreamItem)", "MATCH"]:
            with pytest.raises(errors.InvalidArgumentError):
                await all_of(db.stream.gql(query))


async def test_a_user_is_told_the_rows_that_they_may_see(node: Node) -> None:
    async with opened(node, "default") as db:
        await db.gql(
            "INSERT (:StreamPost {title: 'news', open: true}),"
            " (:StreamPost {title: 'plans', open: false})"
        )
        for right in [
            "MATCH ON GRAPH CURRENT_GRAPH NODES StreamPost FOR (p:StreamPost) WHERE p.open = true",
            "READ ON GRAPH CURRENT_GRAPH NODES StreamPost {title}",
        ]:
            await db.gql(f"GRANT {right} TO PUBLIC")
        theirs = db.for_user(principal_of("alice")).stream
        query = "MATCH (p:StreamPost) RETURN p.title AS title"
        assert await all_of(theirs.gql(query)) == [{"title": "news"}]

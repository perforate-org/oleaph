import re

import pytest

from oleaph import Space, SpaceView, errors, principal_of
from oleaph.graph import Snapshot, SubGraph

from .node import Node, opened

TITLES = "MATCH (p:Post) RETURN p.title AS title ORDER BY title"


async def titles(shown: SpaceView | SubGraph | Snapshot) -> list[object]:
    return [row["title"] for row in (await shown.gql(TITLES)).rows]


async def test_a_user_goes_by_the_principal_that_is_made_of_their_id(
    node: Node,
) -> None:
    alice = principal_of("alice")
    assert alice == principal_of("alice") != principal_of("bob")
    assert re.fullmatch("([a-z2-7]{5}-){10}[a-z2-7]{3}", alice)
    async with opened(node) as db:
        with pytest.raises(errors.InvalidArgumentError, match="principal_of"):
            db.for_user("alice")


async def posted(db: Space, title: str, owner: str) -> None:
    query = "INSERT (:Post {title: $title, owner: $owner})"
    await db.gql(query, title=title, owner=owner)


OWN = "FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC"


async def test_a_user_sees_and_changes_what_they_were_granted(node: Node) -> None:
    alice, bob = principal_of("alice"), principal_of("bob")
    async with opened(node) as db:
        await posted(db, "plans", alice)
        await posted(db, "diary", bob)
        nodes = "ON GRAPH CURRENT_GRAPH NODES Post"
        await db.gql(f"GRANT MATCH {nodes} {OWN}")
        await db.gql(f"GRANT UPDATE {nodes} {{title}} {OWN}")
        await db.gql(f"GRANT READ {nodes} {{title}} TO PUBLIC")
        assert await titles(db) == ["diary", "plans"], "the program sees all"
        assert await titles(db.for_user(None)) == []

        mine = db.for_user(alice)
        assert await titles(mine) == ["plans"]
        assert (await mine.sql("SELECT title FROM post")).rows == [{"title": "plans"}]
        assert await titles(mine.graph.snapshot()) == ["plans"]
        part = mine.graph.sub_graph(nodes={"Post": {"title": "diary"}})
        assert await titles(part) == []

        await mine.gql("MATCH (p:Post) SET p.title = 'old plans'")
        assert await titles(db) == ["diary", "old plans"]
        with pytest.raises(errors.RejectedError):
            await mine.gql("INSERT (:Post {title: 'more'})")


async def test_users_read_a_byzantine_fault_tolerant_space(node: Node) -> None:
    async with opened(node, "ledger") as db:
        await posted(db, "news", principal_of("alice"))
        nodes = "ON GRAPH CURRENT_GRAPH NODES Post"
        await db.gql(f"GRANT MATCH {nodes} {OWN}")
        await db.gql(f"GRANT READ {nodes} {{title}} TO PUBLIC")
        mine = db.for_user(principal_of("alice"))
        assert await titles(mine) == ["news"]
        assert await titles(db.for_user(None)) == []
        with pytest.raises(errors.RejectedError):
            await mine.gql("INSERT (:Post)")

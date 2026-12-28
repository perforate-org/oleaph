from dataclasses import replace
from typing import Any

import pytest

from oleaph import Edge, Graph, Map, NodeId, Step, errors, nodes, t
from oleaph import Node as GraphNode

from .node import Node, opened

FOLLOWS = Step("FOLLOWS")

both = pytest.mark.parametrize("name", ["default", "ledger"])


async def people(graph: Graph, count: int) -> list[NodeId]:
    """``count`` new people."""
    return [await graph.add_node(["Person"], {"nth": at}) for at in range(count)]


@both
async def test_a_node_is_what_it_was_made(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        given = {"name": "Alice", "age": 31, "nick": None}
        alice = await graph.add_node(["Person", "Admin"], given)

        async def found() -> GraphNode:
            node = await graph.get_node(alice)
            assert node is not None
            return replace(node, labels=sorted(node.labels))

        made = {"name": "Alice", "age": 31}
        assert await found() == GraphNode(alice, ["Admin", "Person"], made)
        changed = {"age": 32, "name": None, "city": "Oslo"}
        await graph.set_properties(alice, changed)
        await graph.set_properties(alice, {})
        await graph.remove_labels(alice, ["Admin", "Robot"])
        await graph.add_labels(alice, ["Person", "Mayor", "Skier"])
        left = {"age": 32, "city": "Oslo"}
        assert await found() == GraphNode(alice, ["Mayor", "Person", "Skier"], left)
        beside = await graph.add_node(near=[alice])
        assert nodes.partition(beside) == nodes.partition(alice)
        assert nodes.at(nodes.partition(beside), nodes.index(beside)) == beside
        assert await graph.get_node(beside) == GraphNode(beside, [], {})
        mayors = await db.gql("MATCH (m:Mayor) RETURN m.city AS city")
        assert mayors.rows == [{"city": "Oslo"}]

        assert await graph.remove_node(alice)
        assert not await graph.remove_node(alice)
        assert await graph.get_node(alice) is None
        found_nodes = await graph.get_nodes([beside, alice, beside])
        assert [one and one.id for one in found_nodes] == [beside, None, beside]
        for change in (
            graph.set_properties(alice, {"age": 1}),
            graph.add_labels(alice, ["Person"]),
            graph.remove_labels(alice, ["Person"]),
            graph.add_edge(beside, alice, "FOLLOWS"),
        ):
            with pytest.raises(errors.NodeNotFoundError):
                await change
        with pytest.raises(errors.InvalidArgumentError):
            await graph.add_labels(beside, [""])


@both
async def test_edges_lead_where_they_were_added(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        alice, bob, carol = await people(graph, 3)
        await graph.add_edge(alice, bob, "FOLLOWS", {"since": 2020})
        await graph.add_edge(alice, bob, "FOLLOWS", {"since": 2024})
        await graph.add_edge(alice, carol, "FOLLOWS")
        await graph.add_edge(carol, alice, "KNOWS")
        assert sorted(await graph.neighbors(alice, "FOLLOWS")) == sorted(
            [bob, bob, carol]
        )
        assert await graph.neighbors(carol, "FOLLOWS", direction="in") == [alice]
        assert await graph.neighbors(carol) == [alice]
        assert await graph.neighbors(carol, direction="both") == [alice, alice]
        assert await graph.neighbors(bob) == []
        assert await graph.degree(alice) == 3
        assert await graph.degree(alice, direction="both") == 4
        assert await graph.degree(bob) == 0

        def edge(to: NodeId, **properties: Any) -> Edge:
            return Edge("FOLLOWS", from_=alice, to=to, properties=properties)

        edges = await graph.edges(alice, "FOLLOWS")
        edges.sort(key=lambda edge: edge.properties.get("since", 0))
        assert edges == [edge(carol), edge(bob, since=2020), edge(bob, since=2024)]
        assert await graph.edges(carol, "FOLLOWS", direction="in") == [edge(carol)]

        assert await graph.has_edge(alice, bob, "FOLLOWS")
        assert not await graph.has_edge(bob, alice, "FOLLOWS")
        assert not await graph.has_edge(alice, bob, "KNOWS")
        assert await graph.remove_edges(alice, bob, "FOLLOWS") == 2
        assert await graph.remove_edges(alice, bob, "FOLLOWS") == 0
        await graph.add_edge(alice, bob, "LEADS", {"since": 1}, acyclic=True)
        await graph.add_edge(bob, carol, "LEADS", acyclic=True)
        for led in (alice, carol):
            with pytest.raises(errors.ConstraintViolationError):
                await graph.add_edge(carol, led, "LEADS", acyclic=True)
        assert await graph.neighbors(carol, "LEADS") == []
        [led] = await graph.edges(alice, "LEADS")
        assert led.properties == {"since": 1}
        assert await graph.remove_edges(alice, bob, "LEADS") == 1

        again = await graph.add_node(["Twin"], {"nick": "Al", "nth": 9})
        await graph.add_edge(carol, again, "KNOWS", {"since": 3})
        assert await graph.merge_nodes(alice, again)
        assert not await graph.merge_nodes(alice, again)
        merged = await graph.get_node(alice)
        assert merged is not None
        assert merged.properties["nick"] == "Al"
        assert merged.properties["nth"] == 0
        known = await graph.edges(alice, "KNOWS", direction="in")
        known.sort(key=lambda edge: edge.properties.get("since", 0))
        assert [edge.from_ for edge in known] == [carol, carol]
        assert [edge.properties for edge in known] == [{}, {"since": 3}]
        assert await graph.remove_node(carol)
        assert await graph.neighbors(alice, direction="both") == []
        assert await graph.neighbors(carol) == []


@both
async def test_a_node_with_too_many_edges_to_go_at_once_goes_too(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        [hub] = await people(graph, 1)
        crowd = (
            "MATCH (hub) WHERE ELEMENT_ID(hub) = $hub "
            "FOR nth IN $many INSERT (hub)<-[:LIKES]-(:Fan)"
        )
        for _ in range(3):
            await db.gql(crowd, hub=hub, many=list(range(5500)))
        assert await graph.degree(hub, direction="in") == 16_500
        assert await graph.remove_node(hub)
        assert not await graph.remove_node(hub)
        left = await db.gql("MATCH (:Fan)-[e]->() RETURN COUNT(*) AS likes")
        assert left.rows == [{"likes": 0}]


@both
async def test_the_rest_of_a_graph_is_not_in_a_part_of_it(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        graph = db.graph

        async def named(name: str, *, public: bool) -> NodeId:
            about = {"name": name, "open": public, "age": len(name)}
            return await graph.add_node(["Member"], about)

        ann = await named("Ann", public=True)
        bob = await named("Bobby", public=False)
        carol = await named("Carol", public=True)
        for from_, to in ((ann, bob), (bob, carol), (ann, carol)):
            await graph.add_edge(from_, to, "FOLLOWS", {"since": 2020})
        await graph.add_edge(ann, carol, "BLOCKS")

        public = graph.sub_graph(nodes={"Member": {"open": True}}, edges=["FOLLOWS"])
        assert await public.neighbors(ann) == [carol]
        assert await public.get_node(bob) is None
        assert not await public.has_edge(ann, carol, "BLOCKS")
        assert await public.snapshot().degree(carol, direction="in") == 1
        count = "MATCH (m:Member) RETURN COUNT(*) AS members"
        assert (await public.gql(count)).rows == [{"members": 2}]
        long = public.sub_graph(
            nodes={"Member": {"age": {"gt": 3, "le": 5}, "name": {"ne": "Eve"}}}
        )
        assert (await long.gql(count)).rows == [{"members": 1}]
        assert await graph.sub_graph(nodes=[]).get_node(ann) is None

        await public.set_properties(ann, {"name": "Anne"})
        with pytest.raises(errors.ConstraintViolationError):
            await public.set_properties(ann, {"open": False})
        with pytest.raises(errors.ConstraintViolationError):
            await public.add_node(["Member"])
        with pytest.raises(errors.NodeNotFoundError):
            await public.add_edge(ann, bob, "FOLLOWS")
        assert not await public.remove_node(bob)

        with pytest.raises(ValueError, match="'above' is no comparison"):
            graph.sub_graph(nodes={"Member": {"age": {"above": 3}}})


@both
async def test_a_snapshot_sees_one_moment(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        a, b, c, d = await people(graph, 4)
        for one, other in ((a, b), (a, c), (b, d), (c, d)):
            await graph.add_edge(one, other, "FOLLOWS")
        then = graph.snapshot()
        # Once read, the shard is past the snapshot's moment.
        assert await then.neighbors(d) == []
        await graph.add_edge(d, a, "FOLLOWS")
        await graph.set_properties(b, {"nth": 9})
        assert await then.neighbors(d) == []
        was = await then.get_node(b)
        assert was is not None
        assert was.properties == {"nth": 1}
        nth = "MATCH (n) WHERE element_id(n) = $b RETURN n.nth AS nth"
        assert (await then.gql(nth, b=b)).rows == [{"nth": 1}]
        assert (await graph.snapshot().gql(nth, b=b)).rows == [{"nth": 9}]
        with pytest.raises(errors.InvalidArgumentError):
            await then.gql("INSERT (:Person)")
        assert await then.traverse([a], [FOLLOWS, FOLLOWS]) == [d]
        assert await then.traverse([a], [FOLLOWS, Step(), FOLLOWS]) == []
        assert await then.traverse([a], []) == [a]
        back = await then.traverse([d], [Step(direction="in")])
        assert sorted(back) == sorted([b, c])
        assert await graph.traverse([a], [FOLLOWS, FOLLOWS, FOLLOWS]) == [a]
        path = await graph.shortest_path(d, b, "FOLLOWS")
        assert path is not None
        assert [node.id for node in path.nodes] == [d, a, b]
        assert [edge.label for edge in path.edges] == ["FOLLOWS", "FOLLOWS"]
        assert await then.shortest_path(d, b, "FOLLOWS") is None
        back = await then.shortest_path(d, b, direction="both")
        assert back is not None
        assert [node.id for node in back.nodes] == [d, b]


async def test_what_a_program_keeps_about_a_node_is_a_map_of_them(node: Node) -> None:
    names = Map("names", t.node_id, t.text)
    async with opened(node) as db:
        alice = await db.graph.add_node()
        await db.put(names, alice, "Alice")
        assert await db.range(names) == [(alice, "Alice")]


async def test_a_graph_cannot_be_read_once_the_client_left(node: Node) -> None:
    async with opened(node) as db:
        graph = db.graph
        then = graph.snapshot()
        with pytest.raises(TypeError, match="labels are a list"):
            await graph.add_node("Person")
        with pytest.raises(ValueError, match="is no direction"):
            await graph.neighbors(nodes.at(0, 0), direction="outgoing")  # pyright: ignore[reportArgumentType]
    with pytest.raises(errors.ClosedError):
        await graph.add_node()
    with pytest.raises(errors.ClosedError):
        await then.traverse([], [])
    with pytest.raises(errors.ClosedError):
        graph.snapshot()


def test_a_node_is_of_a_partition_and_a_number() -> None:
    for partition, index in ((-1, 0), (1 << 16, 0), (0, -1), (0, 1 << 32)):
        with pytest.raises(ValueError, match="there is no node"):
            nodes.at(partition, index)

import pytest

from oleaph import (
    Direction,
    EdgeLabel,
    Graph,
    Map,
    NodeId,
    NodeLabel,
    Property,
    Step,
    errors,
    fixed,
    nodes,
    t,
)

from .node import Node, opened

PERSON = NodeLabel(0)
ADMIN = NodeLabel(1)
FOLLOWS = EdgeLabel(0)
RATED = EdgeLabel(1, fixed.f32)
AGE = Property(0, fixed.u32)
BALANCE = Property(1, fixed.i64)

both = pytest.mark.parametrize("name", ["default", "ledger"])


async def people(graph: Graph, count: int) -> list[NodeId]:
    """``count`` new people, the first added first."""
    return [await graph.add_node(labels=[PERSON]) for _ in range(count)]


@both
async def test_edges_lead_where_they_were_added(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        alice, bob, carol = await people(graph, 3)
        for a, b in ((alice, bob), (alice, carol), (bob, carol)):
            await graph.add_edge(a, b, FOLLOWS)
        assert sorted(await graph.neighbors(alice, FOLLOWS)) == sorted([bob, carol])
        followers = await graph.neighbors(carol, FOLLOWS, Direction.INCOMING)
        assert sorted(followers) == sorted([alice, bob])
        assert await graph.degree(carol, FOLLOWS, Direction.INCOMING) == 2
        assert await graph.contains_edge(alice, bob, FOLLOWS)
        assert not await graph.contains_edge(bob, alice, FOLLOWS)
        assert await graph.remove_edge(alice, bob, FOLLOWS)
        assert not await graph.remove_edge(alice, bob, FOLLOWS)
        await graph.remove_node(carol)
        assert await graph.neighbors(bob, FOLLOWS) == []
        with pytest.raises(errors.NodeNotFoundError):
            await graph.neighbors(carol, FOLLOWS)
        with pytest.raises(errors.NodeNotFoundError):
            await graph.add_edge(alice, carol, FOLLOWS)


@both
async def test_nodes_and_edges_carry_typed_values(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        alice, bob = await people(graph, 2)
        assert await graph.property(alice, AGE) is None
        await graph.set_property(alice, AGE, 31)
        await graph.set_property(alice, BALANCE, -5)
        assert await graph.property(alice, AGE) == 31
        assert await graph.property(alice, BALANCE) == -5
        signed = Property(AGE.id, fixed.i32)
        with pytest.raises(errors.TypeMismatchError):
            await graph.property(alice, signed)
        with pytest.raises(errors.TypeMismatchError):
            await graph.set_property(alice, signed, 1)
        assert (
            await graph.property(alice, Property(AGE.id, fixed.bytes(4)))
            == b"\0\0\0\x1f"
        )
        assert await graph.remove_property(alice, AGE) == 31
        assert await graph.remove_property(alice, AGE) is None

        await graph.add_edge_with_value(alice, bob, RATED, 4.5)
        await graph.add_edge_with_value(alice, bob, RATED, 0.5)
        assert sorted(await graph.edges(alice, RATED)) == [(bob, 0.5), (bob, 4.5)]
        # The bytes of 0.5 are less.
        assert await graph.edge_value(alice, bob, RATED) == 0.5
        assert await graph.edge_value(bob, alice, RATED) is None
        with pytest.raises(errors.TypeMismatchError):
            await graph.edge_value(alice, bob, EdgeLabel(RATED.id, fixed.f64))
        await graph.add_edge(alice, bob, FOLLOWS)
        with pytest.raises(errors.TypeMismatchError):
            await graph.edges(alice, EdgeLabel(FOLLOWS.id, fixed.f64))


@both
async def test_nodes_have_labels(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        alice = await graph.add_node(labels=[ADMIN, PERSON])
        assert await graph.node_labels(alice) == [PERSON, ADMIN]
        assert await graph.remove_node_label(alice, ADMIN)
        assert not await graph.remove_node_label(alice, ADMIN)
        assert not await graph.has_node_label(alice, ADMIN)
        assert await graph.add_node_label(alice, ADMIN)
        assert not await graph.add_node_label(alice, ADMIN)
        beside = await graph.add_node(near=[alice])
        assert nodes.partition(beside) == nodes.partition(alice)
        assert nodes.at(nodes.partition(beside), nodes.index(beside)) == beside
        assert await graph.node_labels(beside) == []


@both
async def test_a_snapshot_sees_one_moment(node: Node, name: str) -> None:
    async with opened(node, name) as db:
        graph = db.graph
        a, b, c, d = await people(graph, 4)
        for one, other in ((a, b), (a, c), (b, d), (c, d)):
            await graph.add_edge(one, other, FOLLOWS)
        await graph.set_property(b, AGE, 40)
        then = graph.snapshot()
        # Once read, the shard is past the snapshot's moment.
        assert await then.neighbors(d, FOLLOWS) == []
        await graph.add_edge(d, a, FOLLOWS)
        await graph.set_property(b, AGE, 41)
        out = Step(FOLLOWS)
        assert await then.neighbors_each([b, d], FOLLOWS) == [[d], []]
        assert await then.neighbors_each([], FOLLOWS) == []
        assert await then.property_each([a, b], AGE) == [None, 40]
        assert await then.common_neighbors(b, c, FOLLOWS) == [d]
        assert await then.follow([a], [out, out]) == [d]
        assert await then.follow([a], [out, out, out]) == []
        assert await then.follow([a], []) == [a]
        back = Step(FOLLOWS, Direction.INCOMING)
        assert await then.follow([d], [back]) == sorted([b, c])
        assert await graph.snapshot().follow([a], [out, out, out]) == [a]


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
    with pytest.raises(errors.ClosedError):
        await graph.add_node()
    with pytest.raises(errors.ClosedError):
        await then.follow([], [])
    with pytest.raises(errors.ClosedError):
        graph.snapshot()


def test_labels_are_numbers_of_16_bits_and_an_edges_value_has_a_type() -> None:
    for wide in (-1, 1 << 16):
        with pytest.raises(ValueError, match="is no integer from 0 to 65535"):
            NodeLabel(wide)
        with pytest.raises(ValueError, match="is no integer from 0 to 65535"):
            EdgeLabel(wide)
        with pytest.raises(ValueError, match="is no integer from 0 to 65535"):
            Property(wide, fixed.u8)
    with pytest.raises(TypeError, match="carry nothing"):
        FOLLOWS.carried()
    for partition, index in ((-1, 0), (1 << 16, 0), (0, -1), (0, 1 << 32)):
        with pytest.raises(ValueError, match="there is no node"):
            nodes.at(partition, index)

"""A space's graph, read and changed by the names queries use."""

from abc import ABC, abstractmethod
from collections.abc import Awaitable, Iterable
from dataclasses import dataclass
from typing import TYPE_CHECKING, override

from . import _ask
from ._ask import Direction, Properties, Selection, Step
from ._asking import ask
from ._frame import Reader
from ._shape import integer
from ._told import Told
from ._value import QueryParameter
from .live import LiveView
from .nodes import NodeId
from .query import Edge, Node, Path, QueryResult, decode_result
from .stream import StreamView

if TYPE_CHECKING:
    from . import _native


@dataclass
class _FoundNode:
    node: Node


@dataclass
class _FoundEdge:
    edge: Edge


@dataclass
class _FoundPath:
    path: Path


class GraphReads(ABC):
    """What can be read of a graph, as it is now and as it was alike."""

    __slots__ = ()

    @abstractmethod
    def _query(self, asked: bytes) -> Awaitable[bytes | None]:
        """What the statement ``asked`` lays out comes to."""

    async def _result(self, asked: bytes) -> QueryResult:
        return decode_result(Reader(await self._query(asked)))

    async def _count(self, asked: bytes, column: str) -> int:
        """The number in ``column`` of the only row, or 0 if there is no row."""
        rows = (await self._result(asked)).rows
        return next((integer(row[column]) for row in rows), 0)

    async def get_node(self, id: NodeId) -> Node | None:
        """The node ``id``, or ``None`` if there is none."""
        (node,) = await self.get_nodes([id])
        return node

    async def get_nodes(self, ids: Iterable[NodeId]) -> list[Node | None]:
        """The nodes ``ids``, in their order: ``None`` for each not there."""
        asked = [*ids]
        found = (await self._result(_ask.nodes(asked))).into(_FoundNode)
        nodes = {row.node.id: row.node for row in found}
        return [nodes.get(id) for id in asked]

    async def has_edge(self, from_: NodeId, to: NodeId, label: str) -> bool:
        """Whether there is an edge of ``label`` from ``from_`` to ``to``."""
        return bool((await self._result(_ask.linked(from_, to, label))).rows)

    async def neighbors(
        self, id: NodeId, label: str | None = None, *, direction: Direction = "out"
    ) -> list[NodeId]:
        """The nodes at the other end of ``id``'s edges.

        Each comes once for each edge, in no set order. The edges are those of
        any label unless ``label`` is one::

            await graph.neighbors(alice, "FOLLOWS")  # whom she follows
            await graph.neighbors(alice, "FOLLOWS", direction="in")  # who follow her
        """
        result = await self._result(_ask.neighbors(id, Step(label, direction)))
        return [NodeId(integer(row["neighbor"])) for row in result.rows]

    async def edges(
        self, id: NodeId, label: str | None = None, *, direction: Direction = "out"
    ) -> list[Edge]:
        """The edges :meth:`neighbors` takes, with their properties."""
        result = await self._result(_ask.edges(id, Step(label, direction)))
        return [row.edge for row in result.into(_FoundEdge)]

    async def degree(
        self, id: NodeId, label: str | None = None, *, direction: Direction = "out"
    ) -> int:
        """How many edges :meth:`neighbors` takes."""
        return await self._count(_ask.degree(id, Step(label, direction)), "degree")

    async def traverse(
        self, starts: Iterable[NodeId], steps: Iterable[Step]
    ) -> list[NodeId]:
        """The nodes that ``steps``, one after another, lead to from ``starts``.

        Each comes once, in no set order. The shards pass the walk on among
        themselves, and only where it ends crosses to Python.
        """
        result = await self._result(_ask.follow(starts, steps))
        return [NodeId(integer(row["reached"])) for row in result.rows]

    async def shortest_path(
        self,
        from_: NodeId,
        to: NodeId,
        label: str | None = None,
        *,
        direction: Direction = "out",
    ) -> Path | None:
        """One of the shortest paths from one node to another.

        It has its nodes, both ends among them, and the edges between them; it
        is ``None`` if none leads there. It takes edges of any label unless
        ``label`` is one::

            path = await graph.shortest_path(alice, bob, "KNOWS", direction="both")
            [node.properties["name"] for node in path.nodes]  # Alice, Carol, Bob
        """
        result = await self._result(_ask.shortest(from_, to, Step(label, direction)))
        return next((row.path for row in result.into(_FoundPath)), None)


class GraphChanges(GraphReads):
    """What can be read of a graph and changed in it."""

    __slots__ = ()

    async def add_node(
        self,
        labels: Iterable[str] = (),
        properties: Properties | None = None,
        *,
        near: Iterable[NodeId] = (),
    ) -> NodeId:
        """Adds a node, and returns its id.

        ::

            alice = await graph.add_node(["Person"], {"name": "Alice"})

        ``near`` are the nodes its edges will lead to or from. No edge is
        added: the node goes on the shard that holds the most of them, where
        edges between them are the cheapest, since an edge between two shards
        takes a transaction.
        """
        asked = _ask.add_node(labels, properties or {}, near)
        return NodeId(await self._count(asked, "id"))

    async def remove_node(self, id: NodeId) -> bool:
        """Removes the node ``id`` and every edge at it, if there is one.

        It returns whether there was. Its id is never used again. What a
        ``Map`` keeps under it is not the graph's, and stays.

        All of it goes at once, but for a node of more than 16,384 edges, which
        loses some first: others may find it with the rest, and if the call
        fails part way the rest stays, for another call to remove.
        """
        return await self._count(_ask.remove_node(id), "removed") > 0

    async def merge_nodes(self, keep: NodeId, other: NodeId) -> bool:
        """Makes two nodes one, returning whether there were both.

        ``keep`` gets the edges of ``other``, its labels, and the properties
        that ``keep`` lacks; ``other`` is gone then. An edge between the two
        goes too::

            # One person signed up twice.
            await graph.merge_nodes(alice, alice_again)

        All of it is done at once, but for a node of more than 16,384 edges,
        some of which are moved first: others may find it with the rest, and if
        the call fails part way another one goes on from there.
        """
        return await self._count(_ask.merge_nodes(keep, other), "merged") > 0

    async def set_properties(self, id: NodeId, properties: Properties) -> None:
        """Gives the node ``id`` each of ``properties``, in place of any it had.

        ``None`` takes the property away. Its other properties stay.
        """
        await self._query(_ask.set_properties(id, properties))

    async def add_labels(self, id: NodeId, labels: Iterable[str]) -> None:
        """Gives the node ``id`` those of ``labels`` that it does not have."""
        await self._query(_ask.add_labels(id, labels))

    async def remove_labels(self, id: NodeId, labels: Iterable[str]) -> None:
        """Takes those of ``labels`` that the node ``id`` has away from it."""
        await self._query(_ask.remove_labels(id, labels))

    async def add_edge(
        self,
        from_: NodeId,
        to: NodeId,
        label: str,
        properties: Properties | None = None,
        *,
        acyclic: bool = False,
    ) -> None:
        """Adds an edge from ``from_`` to ``to``, beside any there are already.

        With ``acyclic``, only where that closes no cycle of edges of
        ``label``: otherwise it fails with ``ConstraintViolationError``.

        ::

            await graph.add_edge(folder, inner, "CONTAINS", acyclic=True)
        """
        ask = _ask.add_edge(from_, to, label, properties or {}, acyclic=acyclic)
        await self._query(ask)

    async def remove_edges(self, from_: NodeId, to: NodeId, label: str) -> int:
        """Removes every edge of ``label`` from ``from_`` to ``to``: how many."""
        return await self._count(_ask.remove_edges(from_, to, label), "removed")


class Graph(GraphChanges):
    """The graph of a space, on however many shards.

    It has nodes with labels and properties, and directed edges between them,
    each with a label and properties. It is the graph that ``Space.gql``
    queries, by the same names, and each method is one small query: it sees the
    graph as of one moment, and makes all of its change or none. Reads find
    nothing at a node that is not there, and changes to it fail as
    ``NodeNotFoundError``.
    """

    __slots__ = ("_inner", "_told", "_within")

    def __init__(
        self, native: "_native.Graph", told: Told, within: bytes = b""
    ) -> None:
        self._inner = native
        self._told = told
        self._within = within

    @override
    def _query(self, asked: bytes) -> Awaitable[bytes | None]:
        return ask(self._told, self._inner.query, asked, self._within)

    def sub_graph(
        self, *, nodes: Selection | None = None, edges: Selection | None = None
    ) -> "SubGraph":
        """A part of the graph: some of its nodes and edges, or all of either.

        They are chosen by label and by their properties. An edge is in it only
        if both of its ends are.

        ::

            open = graph.sub_graph(
                nodes={"Person": {"public": True}, "Post": {}},
                edges=["FOLLOWS", "WROTE"],
            )
            await open.neighbors(alice, label="FOLLOWS")  # those who are public

        It is read and changed as if nothing else were there. What would leave
        something outside of it, as a new node that it does not choose, fails as
        ``ConstraintViolationError``. Only a node that is removed, or made one
        with another, takes edges with it that are outside.

        It copies nothing, and follows what others change. A part of a part has
        what both choose.
        """
        within = self._within + _ask.within(nodes, edges)
        return SubGraph(self._inner, self._told, within)

    def snapshot(self) -> "Snapshot":
        """The graph as it is now, for reads that must agree with each other.

        Now is a millisecond on this client's clock. A change made after this,
        but which its shard stamps no later, is seen, by every read of the
        snapshot alike: one within the millisecond, or one that comes to a
        Byzantine fault tolerant shard, whose time trails the clocks of its
        replicas, before the snapshot is first read there.
        """
        return Snapshot(self._inner.snapshot(), self._told, self._within)


class SubGraph(Graph):
    """A part of a space's graph, as :meth:`Graph.sub_graph` chose it."""

    __slots__ = ()

    async def gql(self, query: str, /, **parameters: QueryParameter) -> QueryResult:
        """What it answers ``query``, as ``Space.gql`` does.

        Nothing else is found or changed.
        """
        return await self._result(_ask.gql(query, parameters))

    async def sql(self, query: str, /, *parameters: QueryParameter) -> QueryResult:
        """What it answers ``query``, as ``Space.sql`` does."""
        return await self._result(_ask.sql(query, parameters))


class SpaceView:
    """What a space shows of its graph.

    That is all of it to the program, and to a user of the program what they
    were granted (``Space.for_user``).
    """

    __slots__ = ("_shown", "_told")

    def __init__(self, graph: "_native.Graph", told: Told) -> None:
        self._shown = graph
        self._told = told

    @property
    def graph(self) -> Graph:
        """The space's graph."""
        return Graph(self._shown, self._told)

    async def gql(self, query: str, /, **parameters: QueryParameter) -> QueryResult:
        """What the space's graph answers ``query``, in GQL (ISO/IEC 39075).

        The query's parameters ``$name`` are the values of ``parameters``::

            query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name"
            result = await db.gql(query, age=30)
            result.rows  # [{"name": "Alice"}, ...]

        It sees the graph as of one moment, whichever shards hold it. One that
        changes the graph makes all its changes at one moment, or none. Give
        what comes from outside as a parameter, never as a part of ``query``. A
        query that is not valid or not supported fails as
        ``InvalidArgumentError``, and one that fails over the values it finds as
        ``QueryFailedError``.
        """
        return await self._query(_ask.gql(query, parameters))

    async def sql(self, query: str, /, *parameters: QueryParameter) -> QueryResult:
        """What the space's graph answers ``query``, in SQL.

        The query's parameters ``$1``, ``$2``, … are ``parameters`` in order::

            result = await db.sql("SELECT name FROM person WHERE age > $1", 30)

        Each label is a table: one of nodes has their properties as its
        columns, and one of edges has ``id``, ``src`` and ``dst`` too. It
        answers, changes the graph and fails as :meth:`gql` does.
        """
        return await self._query(_ask.sql(query, parameters))

    @property
    def live(self) -> LiveView:
        """Queries whose answers are told again whenever they change.

        See :class:`Live`.
        """
        return LiveView(self._shown)

    @property
    def stream(self) -> StreamView:
        """Queries whose answers come row by row, however long they are.

        See :class:`RowStream`.
        """
        return StreamView(self._shown, self._told)

    async def _query(self, asked: bytes) -> QueryResult:
        return decode_result(Reader(await ask(self._told, self._shown.query, asked)))


class Snapshot(GraphReads):
    """A space's graph as of one moment, whichever shards hold it.

    Its reads agree with each other: a change made meanwhile is seen by all of
    them or by none. A shard remembers its graph a while back only, so take
    one, read, and drop it: later reads fail as ``SnapshotExpiredError``, and a
    new snapshot may do.
    """

    __slots__ = ("_inner", "_told", "_within")

    def __init__(self, native: "_native.Snapshot", told: Told, within: bytes) -> None:
        self._inner = native
        self._told = told
        self._within = within

    @override
    def _query(self, asked: bytes) -> Awaitable[bytes | None]:
        return ask(self._told, self._inner.query, asked, self._within)

    async def gql(self, query: str, /, **parameters: QueryParameter) -> QueryResult:
        """What the graph as it was answers ``query``, as ``Space.gql`` does.

        One that changes the graph fails as ``InvalidArgumentError``.
        """
        return await self._result(_ask.gql(query, parameters))

    async def sql(self, query: str, /, *parameters: QueryParameter) -> QueryResult:
        """What the graph as it was answers ``query``, as ``Space.sql`` does."""
        return await self._result(_ask.sql(query, parameters))

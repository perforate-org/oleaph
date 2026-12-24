"""A namespace's graph, read and changed.

Its operations have the names ``oleaph-sdk`` and ``lara-graph`` give them.
"""

from abc import ABC, abstractmethod
from collections.abc import Awaitable, Iterable, Sequence
from struct import Struct
from typing import TYPE_CHECKING, Any, override

from ._frame import SHORT, UNSIGNED, Reader, sized
from ._wire import (
    Changing,
    Did,
    Reading,
    Spelling,
    expect,
    maybe,
    node_list,
    present,
    typed,
    typed_value,
    unpack_nodes,
)
from .labels import Direction, EdgeLabel, NodeLabel, Property, Step
from .nodes import NodeId

if TYPE_CHECKING:
    from . import _native

_ALONG = Struct("<BQHB")
"""A read of a node's edges: which, the node, the label and the direction."""

_BETWEEN = Struct("<BQHQ")
"""What is asked of the edges of a label from one node to another."""

_OWN = Struct("<BQH")
"""What is asked of a node's own label or property."""

_OF = Struct("<BQ")
"""What is asked of a node."""

_NODE = Struct("<Q")
_HOP = Struct("<HB")
_NAMED = Struct("<BH")

_NODES = 0
_EDGES = 1
"""The kinds of label a name may be of, as ``driver/src/query.rs`` reads them."""


class _Reads(ABC):
    """What can be read of one node, from one shard."""

    __slots__ = ()

    @abstractmethod
    def _find(self, asked: bytes) -> Awaitable[bytes | None]:
        """What the one read ``asked`` lays out finds."""

    async def _found(self, reading: Reading, asked: bytes) -> Reader:
        return expect(Reader(await self._find(asked)), reading)

    async def neighbors(
        self,
        a: NodeId,
        label: EdgeLabel[Any],
        direction: Direction = Direction.OUTGOING,
    ) -> list[NodeId]:
        """The nodes at the other end of ``a``'s edges of ``label``.

        Each comes once for each edge, in no set order.
        """
        asked = _along(Reading.NEIGHBORS, a, label, direction)
        return unpack_nodes(await self._found(Reading.NEIGHBORS, asked))

    async def edges[V](
        self,
        a: NodeId,
        label: EdgeLabel[V],
        direction: Direction = Direction.OUTGOING,
    ) -> list[tuple[NodeId, V]]:
        """The nodes :meth:`neighbors` finds, each with what its edge carries.

        Fails as ``TypeMismatchError`` when that is no ``V``.
        """
        value = label.carried()
        found = await self._found(
            Reading.EDGES, _along(Reading.EDGES, a, label, direction)
        )
        return found.many(
            lambda read: (
                NodeId(read.one(_NODE)),
                present(maybe(read, value, Spelling.EDGE)),
            )
        )

    async def edge_value[V](
        self, a: NodeId, b: NodeId, label: EdgeLabel[V]
    ) -> V | None:
        """What an edge from ``a`` to ``b`` carries, if there is one.

        It is the least value, by its bytes, of several.
        """
        value = label.carried()
        found = await self._between(a, b, label)
        if found.one(UNSIGNED) == 0:
            return None
        return present(maybe(found, value, Spelling.EDGE))

    async def contains_edge(self, a: NodeId, b: NodeId, label: EdgeLabel[Any]) -> bool:
        """Whether there is an edge from ``a`` to ``b``."""
        return (await self._between(a, b, label)).one(UNSIGNED) > 0

    async def degree(
        self,
        a: NodeId,
        label: EdgeLabel[Any],
        direction: Direction = Direction.OUTGOING,
    ) -> int:
        """How many edges of ``label`` ``a`` has in ``direction``."""
        asked = _along(Reading.DEGREE, a, label, direction)
        return (await self._found(Reading.DEGREE, asked)).one(UNSIGNED)

    async def property[V](self, node: NodeId, property: Property[V]) -> V | None:
        """What ``node`` has under ``property``, if anything.

        Fails as ``TypeMismatchError`` when it is no ``V``.
        """
        asked = _OWN.pack(Reading.PROPERTY, node, property.id)
        found = await self._found(Reading.PROPERTY, asked)
        return maybe(found, property.value, Spelling.NODE)

    async def node_labels(self, node: NodeId) -> list[NodeLabel]:
        """``node``'s labels, ascending."""
        found = await self._found(Reading.LABELS, _OF.pack(Reading.LABELS, node))
        return found.many(lambda read: NodeLabel(read.one(SHORT)))

    async def has_node_label(self, node: NodeId, label: NodeLabel) -> bool:
        """Whether ``node`` has ``label``."""
        return label in await self.node_labels(node)

    async def _between(self, a: NodeId, b: NodeId, label: EdgeLabel[Any]) -> Reader:
        """What each edge from ``a`` to ``b`` carries, the least first."""
        asked = _BETWEEN.pack(Reading.BETWEEN, a, label.id, b)
        return await self._found(Reading.BETWEEN, asked)


class Graph(_Reads):
    """The graph of a namespace, on however many shards.

    It has nodes, and labeled, directed edges between them. Each method asks
    the shards that hold the nodes, in one round trip unless it says
    otherwise. One that reads a node reads it as its shard applied it last;
    :meth:`snapshot` reads many as of one moment. A node that is not there
    fails the call as ``NodeNotFoundError``.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: "_native.Namespace") -> None:
        self._inner = native

    @override
    def _find(self, asked: bytes) -> Awaitable[bytes | None]:
        return self._inner.read_graph(asked)

    async def _change(self, asked: bytes, did: Did) -> Reader:
        """What the one change ``asked`` lays out came to, if it ``did`` that."""
        return expect(Reader(await self._inner.change_graph(asked)), did)

    async def add_node(
        self, *, labels: Iterable[NodeLabel] = (), near: Iterable[NodeId] = ()
    ) -> NodeId:
        """Adds a node with ``labels``, in any order, repeats counted once.

        ``near`` are the nodes its edges will lead to or from. No edge is
        added: the node goes on the shard that holds the most of them, where
        edges between them are the cheapest, since an edge between two shards
        takes a transaction.
        """
        given = [SHORT.pack(label.id) for label in labels]
        asked = _counted(given, near)
        added = expect(Reader(await self._inner.add_node(asked)), Did.ADDED)
        return NodeId(added.one(_NODE))

    async def remove_node(self, node: NodeId) -> None:
        """Removes ``node`` with its labels, its properties and every edge at it.

        It goes at once, wherever its edges lead: one round trip when one
        shard holds all of their nodes, one transaction across the shards
        otherwise. Only a node of more than 16,384 edges loses some first, in
        transactions of their own: if this fails part way the rest stay, for
        another call to remove. A node once removed never comes back, nor does
        its id. What a ``Map`` keeps under it is not the graph's, and stays.
        """
        await self._change(_OF.pack(Changing.REMOVE_NODE, node), Did.REMOVED)

    async def add_edge(self, a: NodeId, b: NodeId, label: EdgeLabel[Any]) -> None:
        """Adds an edge from ``a`` to ``b``, alongside any there is already.

        One round trip when one shard holds both, one transaction across the
        two otherwise.
        """
        await self._change(_BETWEEN.pack(Changing.ADD_EDGE, a, label.id, b), Did.LINKED)

    async def add_edge_with_value[V](
        self, a: NodeId, b: NodeId, label: EdgeLabel[V], value: V
    ) -> None:
        """Adds an edge that carries ``value``, as :meth:`add_edge` adds one.

        The edges of a label all carry values of one type, or all none: fails
        as ``TypeMismatchError`` when there are others.
        """
        edge = _BETWEEN.pack(Changing.ADD_EDGE_WITH_VALUE, a, label.id, b)
        carried = typed_value(label.carried(), value, Spelling.EDGE)
        await self._change(edge + carried, Did.LINKED)

    async def remove_edge(self, a: NodeId, b: NodeId, label: EdgeLabel[Any]) -> bool:
        """Removes one edge from ``a`` to ``b``, returning whether there was one.

        Of several, it removes one that carries the least value, by its bytes.
        """
        asked = _BETWEEN.pack(Changing.REMOVE_EDGE, a, label.id, b)
        return (await self._change(asked, Did.UNLINKED)).yes()

    async def set_property[V](
        self, node: NodeId, property: Property[V], value: V
    ) -> None:
        """Gives ``node`` ``value`` under ``property``, in place of any it had.

        The values of a property are all of one type: fails as ``TypeMismatchError``
        when there are others.
        """
        at = _OWN.pack(Changing.SET_PROPERTY, node, property.id)
        given = typed_value(property.value, value, Spelling.NODE)
        await self._change(at + given, Did.VALUED)

    async def remove_property[V](self, node: NodeId, property: Property[V]) -> V | None:
        """Takes away what ``node`` has under ``property``, returning it."""
        at = _OWN.pack(Changing.REMOVE_PROPERTY, node, property.id)
        was = await self._change(at + typed(property.value), Did.VALUED)
        return maybe(was, property.value, Spelling.NODE)

    async def add_node_label(self, node: NodeId, label: NodeLabel) -> bool:
        """Gives ``node`` ``label``, returning whether it is new to it."""
        asked = _OWN.pack(Changing.ADD_NODE_LABEL, node, label.id)
        return (await self._change(asked, Did.LABELED)).yes()

    async def remove_node_label(self, node: NodeId, label: NodeLabel) -> bool:
        """Takes ``label`` away from ``node``, returning whether it had it."""
        asked = _OWN.pack(Changing.REMOVE_NODE_LABEL, node, label.id)
        return (await self._change(asked, Did.UNLABELED)).yes()

    async def name_label(self, label: NodeLabel | EdgeLabel[Any], name: str) -> None:
        """Calls ``label`` what queries (``Namespace.gql``) are to know it by.

        One round trip when it is called so already, two otherwise. A name is
        for good: fails as ``AlreadyExistsError`` when the label has another, or another
        label has the name. A label below 32,768 may have one; the others are
        for the names that queries themselves add.
        """
        kind = _NODES if isinstance(label, NodeLabel) else _EDGES
        named = _NAMED.pack(kind, label.id) + sized(name.encode())
        await self._inner.name_label(named)

    def snapshot(self) -> "Snapshot":
        """The graph as it is now, for reads that must agree with each other.

        Now is a millisecond on this client's clock. A change made after this,
        but which its shard stamps no later, is seen, by every read of the
        snapshot alike: one within the millisecond, or one that comes to a
        Byzantine fault tolerant shard, whose time trails the clocks of its
        replicas, before the snapshot is first read there.
        """
        return Snapshot(self._inner.snapshot())


class Snapshot(_Reads):
    """A namespace's graph as of one moment, whichever shards hold it.

    Its reads agree with each other: an edge added or removed meanwhile is
    seen by all of them or by none. A shard remembers its graph a while back
    only, so take one, read, and drop it: later reads fail as ``SnapshotExpiredError``,
    and a new snapshot may do.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: "_native.Snapshot") -> None:
        self._inner = native

    @override
    def _find(self, asked: bytes) -> Awaitable[bytes | None]:
        return self._inner.read(asked)

    async def neighbors_each(
        self,
        nodes: Sequence[NodeId],
        label: EdgeLabel[Any],
        direction: Direction = Direction.OUTGOING,
    ) -> list[list[NodeId]]:
        """What :meth:`neighbors` finds of each of ``nodes``, in their order.

        Every shard that holds some is asked at once.
        """
        asked = [_along(Reading.NEIGHBORS, node, label, direction) for node in nodes]
        found = Reader(await self._find(b"".join(asked)))
        return [unpack_nodes(expect(found, Reading.NEIGHBORS)) for _ in nodes]

    async def property_each[V](
        self, nodes: Sequence[NodeId], property: Property[V]
    ) -> list[V | None]:
        """What :meth:`property` finds of each of ``nodes``, in their order.

        Every shard that holds some is asked at once.
        """
        asked = [_OWN.pack(Reading.PROPERTY, node, property.id) for node in nodes]
        found = Reader(await self._find(b"".join(asked)))
        return [
            maybe(expect(found, Reading.PROPERTY), property.value, Spelling.NODE)
            for _ in nodes
        ]

    async def common_neighbors(
        self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel[Any],
        direction: Direction = Direction.OUTGOING,
    ) -> list[NodeId]:
        """The nodes both ``a`` and ``b`` have edges of ``label`` to.

        Each comes once, in ascending order.
        """
        of_a, of_b = await self.neighbors_each([a, b], label, direction)
        return sorted(set(of_a).intersection(of_b))

    async def follow(
        self, starts: Iterable[NodeId], steps: Iterable[Step]
    ) -> list[NodeId]:
        """The nodes that ``steps`` lead to from ``starts``, hop by hop.

        Each comes once, in ascending order. Each hop asks every shard that
        holds some of the nodes reached at once, and only the last crosses to
        Python.
        """
        hops = [_HOP.pack(step.label.id, step.direction.value) for step in steps]
        found = Reader(await self._inner.follow(_counted(hops, starts)))
        return unpack_nodes(expect(found, Reading.NEIGHBORS))


def _along(
    reading: Reading, a: NodeId, label: EdgeLabel[Any], direction: Direction
) -> bytes:
    """Lays out the read of ``a``'s edges of ``label`` in ``direction``."""
    return _ALONG.pack(reading, a, label.id, direction.value)


def _counted(each: list[bytes], nodes: Iterable[NodeId]) -> bytes:
    """``each``, after how many there are, then ``nodes``."""
    return UNSIGNED.pack(len(each)) + b"".join(each) + node_list(nodes)

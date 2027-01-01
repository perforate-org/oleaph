"""What may be asked of a space's graph, each as the frame that asks it.

``crates/access/gql/src/query/statement/frame.rs`` is the other side.
"""

from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from enum import IntEnum
from typing import Literal, TypedDict, cast

from ._frame import BYTE, NODE, UNSIGNED, Reader, sized
from ._value import QueryParameter, encode_record, encode_value
from .nodes import NodeId

type Direction = Literal["out", "in", "both"]
"""Which way edges are taken from a node: along them, against them, or both."""

type Properties = Mapping[str, QueryParameter]
"""Values by the names of properties."""


class Comparison(TypedDict, total=False):
    """How a property compares: every one that is given holds.

    ``eq`` is equal, ``ne`` is not, ``lt`` and ``gt`` are less and greater, and
    ``le`` and ``ge`` or equal.
    """

    eq: QueryParameter
    ne: QueryParameter
    lt: QueryParameter
    le: QueryParameter
    gt: QueryParameter
    ge: QueryParameter


type Conditions = Mapping[str, QueryParameter | Comparison]
"""What holds of a node or an edge, by its properties.

Each equals the value given, or compares as said, and none does that is not
there. A record to equal is given as ``{"eq": record}``.
"""

type Selection = Iterable[str] | Mapping[str, Conditions]
"""Nodes or edges of some labels: all of them, or where the conditions hold."""

_COMPARISONS = {"eq": 0, "ne": 1, "lt": 2, "le": 3, "gt": 4, "ge": 5}

_WAYS: dict[Direction, int] = {"out": 0, "in": 1, "both": 2}


@dataclass(frozen=True, slots=True)
class Step:
    """One step of :meth:`Graph.traverse`: the edges it takes from each node.

    They are those of any label unless ``label`` is one.
    """

    label: str | None = None
    direction: Direction = "out"


class _Tag(IntEnum):
    GQL = 0
    ADD_NODE = 1
    REMOVE_NODE = 2
    ADD_EDGE = 3
    REMOVE_EDGES = 4
    SET_PROPERTIES = 5
    ADD_LABELS = 6
    REMOVE_LABELS = 7
    NODES = 8
    NEIGHBORS = 9
    EDGES = 10
    DEGREES = 11
    LINKED = 12
    FOLLOW = 13
    SQL = 14
    SHORTEST = 15
    MERGE_NODES = 16
    ADD_EDGE_ACYCLIC = 17
    WITHIN = 18


_NAMES = {
    _Tag.NODES: "get_nodes",
    _Tag.DEGREES: "degree",
    _Tag.LINKED: "has_edge",
    _Tag.FOLLOW: "traverse",
    _Tag.SHORTEST: "shortest_path",
    _Tag.ADD_EDGE_ACYCLIC: "add_edge",
}
"""What a program calls those by that it calls by another name."""


def operation(asked: bytes) -> str:
    """The name of the method that asks what ``asked`` does."""
    tag = _Tag(asked[0])
    return _NAMES.get(tag, tag.name.lower())


def query(asked: bytes) -> str | None:
    """The text of the query that ``asked`` asks, if it asks one."""
    reader = Reader(asked)
    return reader.text() if reader.one(BYTE) in (_Tag.GQL, _Tag.SQL) else None


def _asking(tag: _Tag, *parts: bytes) -> bytes:
    return BYTE.pack(tag) + b"".join(parts)


def _many(each: Iterable[bytes]) -> bytes:
    """``each``, after how many there are."""
    parts = [*each]
    return UNSIGNED.pack(len(parts)) + b"".join(parts)


def _name(name: str) -> bytes:
    return sized(name.encode())


def _names(names: Iterable[str]) -> bytes:
    if isinstance(names, str):
        raise TypeError(f"labels are a list, as [{names!r}]")
    return _many(_name(name) for name in names)


def _nodes(ids: Iterable[NodeId]) -> bytes:
    return _many(NODE.pack(id) for id in ids)


def _hop(step: Step) -> bytes:
    way = _WAYS.get(step.direction)
    if way is None:
        raise ValueError(f'{step.direction!r} is no direction: "out", "in" or "both"')
    return BYTE.pack(way) + _names([] if step.label is None else [step.label])


def within(nodes: Selection | None, edges: Selection | None) -> bytes:
    """Comes before what is then asked of a part of the graph alone.

    ``crates/access/gql/src/catalog/permit/sub_graph.rs`` reads the part.
    """
    return _asking(_Tag.WITHIN, _selection(nodes), _selection(edges))


def _selection(selection: Selection | None) -> bytes:
    if selection is None:
        return BYTE.pack(0)
    if isinstance(selection, str):
        raise TypeError(f"labels are a list, as [{selection!r}]")
    each: Mapping[str, Conditions] = (
        cast("Mapping[str, Conditions]", selection)
        if isinstance(selection, Mapping)
        else {label: {} for label in selection}
    )
    labels = (
        _name(label) + _many(_tests(conditions)) for label, conditions in each.items()
    )
    return BYTE.pack(1) + _many(labels)


def _tests(conditions: Conditions) -> Iterator[bytes]:
    for name, condition in conditions.items():
        compared: Mapping[str, QueryParameter] = (
            cast("Mapping[str, QueryParameter]", condition)
            if isinstance(condition, Mapping)
            else {"eq": condition}
        )
        for how, value in compared.items():
            tag = _COMPARISONS.get(how)
            if tag is None:
                known = ", ".join(_COMPARISONS)
                raise ValueError(f"{name}: {how!r} is no comparison: {known}")
            if value is None:
                raise ValueError(f"{name}: nothing compares with None")
            # One value to compare with, where a grant may have several.
            one = BYTE.pack(1) + _many([sized(encode_value(value))])
            yield _name(name) + BYTE.pack(tag) + one


def gql(text: str, parameters: Properties) -> bytes:
    """The query ``text``, in GQL, whose parameters are ``parameters``."""
    return _asking(_Tag.GQL, _name(text), encode_record(parameters))


def sql(text: str, parameters: Sequence[QueryParameter]) -> bytes:
    """The query ``text``, in SQL, whose parameters are ``parameters`` in order."""
    return _asking(_Tag.SQL, _name(text), encode_value(parameters))


def add_node(
    labels: Iterable[str], properties: Properties, near: Iterable[NodeId]
) -> bytes:
    """Adds a node: its ``id``."""
    given = encode_record(properties)
    return _asking(_Tag.ADD_NODE, _names(labels), _nodes(near), given)


def remove_node(id: NodeId) -> bytes:
    """Removes a node: how many are ``removed``."""
    return _asking(_Tag.REMOVE_NODE, NODE.pack(id))


def merge_nodes(keep: NodeId, other: NodeId) -> bytes:
    """Makes two nodes one: 1 is ``merged`` if there were both."""
    return _asking(_Tag.MERGE_NODES, NODE.pack(keep), NODE.pack(other))


def add_edge(
    from_: NodeId, to: NodeId, label: str, properties: Properties, *, acyclic: bool
) -> bytes:
    """Adds an edge, if ``acyclic`` only where it closes no cycle."""
    ends = NODE.pack(from_) + NODE.pack(to)
    tag = _Tag.ADD_EDGE_ACYCLIC if acyclic else _Tag.ADD_EDGE
    return _asking(tag, ends, _name(label), encode_record(properties))


def remove_edges(from_: NodeId, to: NodeId, label: str) -> bytes:
    """Removes edges: how many are ``removed``."""
    return _asking(_Tag.REMOVE_EDGES, NODE.pack(from_), NODE.pack(to), _name(label))


def set_properties(id: NodeId, properties: Properties) -> bytes:
    """Sets properties of a node, or takes them away."""
    return _asking(_Tag.SET_PROPERTIES, NODE.pack(id), encode_record(properties))


def add_labels(id: NodeId, labels: Iterable[str]) -> bytes:
    """Gives a node labels."""
    return _asking(_Tag.ADD_LABELS, NODE.pack(id), _names(labels))


def remove_labels(id: NodeId, labels: Iterable[str]) -> bytes:
    """Takes labels away from a node."""
    return _asking(_Tag.REMOVE_LABELS, NODE.pack(id), _names(labels))


def nodes(ids: Iterable[NodeId]) -> bytes:
    """Reads nodes: each ``node`` that is there."""
    return _asking(_Tag.NODES, _nodes(ids))


def neighbors(id: NodeId, step: Step) -> bytes:
    """Takes a step from a node: the ``neighbor`` at the end of each edge."""
    return _asking(_Tag.NEIGHBORS, _nodes([id]), _hop(step))


def edges(id: NodeId, step: Step) -> bytes:
    """Takes a step from a node: each ``edge``."""
    return _asking(_Tag.EDGES, _nodes([id]), _hop(step))


def degree(id: NodeId, step: Step) -> bytes:
    """Takes a step from a node: the ``degree``, no row where it is none."""
    return _asking(_Tag.DEGREES, _nodes([id]), _hop(step))


def linked(from_: NodeId, to: NodeId, label: str) -> bytes:
    """Looks for an edge: a row where there is one."""
    return _asking(_Tag.LINKED, NODE.pack(from_), NODE.pack(to), _name(label))


def shortest(from_: NodeId, to: NodeId, step: Step) -> bytes:
    """Looks for a shortest path: a row with the ``path`` where there is one."""
    return _asking(_Tag.SHORTEST, NODE.pack(from_), NODE.pack(to), _hop(step))


def follow(starts: Iterable[NodeId], steps: Iterable[Step]) -> bytes:
    """Takes steps, one after another: each node ``reached``, once."""
    return _asking(_Tag.FOLLOW, _nodes(starts), _many(_hop(step) for step in steps))

"""How reads and changes of a graph, and what they come to, lie as bytes.

They lie as they travel between a client and a shard: ``crates/disk/graph/src``
says it, in ``read.rs``, ``change.rs``, ``read/found.rs`` and
``partitions/answer.rs``. ``driver/src/graph.rs`` is the other side.
"""

from collections.abc import Iterable
from enum import Enum, IntEnum, auto
from struct import Struct, pack
from typing import Any

from ._fixed import Fixed, Kind
from ._frame import BYTE, UNSIGNED, Reader
from .errors import InternalError, TypeMismatchError
from .nodes import NodeId

_TYPE = Struct("<BB")
"""The type of a value: its kind and its width."""


class Reading(IntEnum):
    """The reads of ``GraphRead``. What each finds has the same tag."""

    NEIGHBORS = 1
    EDGES = 2
    DEGREE = 3
    BETWEEN = 4
    PROPERTY = 5
    LABELS = 6


class Changing(IntEnum):
    """The changes of ``Change``."""

    ADD_EDGE = 2
    REMOVE_EDGE = 3
    SET_PROPERTY = 5
    REMOVE_PROPERTY = 6
    ADD_NODE_LABEL = 7
    REMOVE_NODE_LABEL = 8
    ADD_EDGE_WITH_VALUE = 9
    REMOVE_NODE = 10


class Did(IntEnum):
    """What a change did, as ``Answer`` says."""

    ADDED = 1
    LINKED = 2
    UNLINKED = 3
    VALUED = 5
    LABELED = 6
    UNLABELED = 7
    REMOVED = 8


class Spelling(Enum):
    """Which of a value's two spellings a frame holds: an edge's or a node's."""

    EDGE = auto()
    NODE = auto()


def typed(type: Fixed[Any]) -> bytes:
    """The type of a value."""
    return _TYPE.pack(type.kind.value, type.width)


def typed_value[V](type: Fixed[V], value: V, spelling: Spelling) -> bytes:
    """A value, after its type."""
    encode = type.encode if spelling is Spelling.EDGE else type.encode_sorted
    return typed(type) + encode(value)


def maybe[V](read: Reader, type: Fixed[V], spelling: Spelling) -> V | None:
    """The value ``read`` is at, if there is one, as a ``type``."""
    if not read.yes():
        return None
    kind, width = read.all(_TYPE)
    # Raw bytes are what any value of the width is read as.
    if width != type.width or (type.kind is not Kind.RAW and kind != type.kind.value):
        raise TypeMismatchError("its values there are of another type")
    decode = type.decode if spelling is Spelling.EDGE else type.decode_sorted
    return decode(read.raw(width))


def present[V](value: V | None) -> V:
    """What an edge carries: something, as its label says."""
    if value is None:
        raise TypeMismatchError("its edges carry nothing")
    return value


def expect(read: Reader, tag: Reading | Did) -> Reader:
    """Reads past ``tag``, which says that the answer is to what was asked."""
    said = read.one(BYTE)
    if said != tag:
        raise InternalError(f"answered as {said}, not {tag!r}")
    return read


def node_list(nodes: Iterable[NodeId]) -> bytes:
    """Nodes, one after another."""
    each = [*nodes]
    return pack(f"<{len(each)}Q", *each)


def unpack_nodes(read: Reader) -> list[NodeId]:
    """Nodes, after how many there are."""
    layout = Struct(f"<{read.one(UNSIGNED)}Q")
    return [*read.all(layout)]

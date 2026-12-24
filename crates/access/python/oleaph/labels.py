"""What a graph's nodes and edges are told apart by, each a number."""

from dataclasses import dataclass
from enum import Enum
from typing import Any, overload

from ._fixed import Fixed

_IDS = range(1 << 16)
"""The numbers of labels of a kind, and of properties."""


def _numbered(id: int) -> int:
    if id not in _IDS:
        raise ValueError(f"{id} is no integer from 0 to {_IDS[-1]}")
    return id


class Direction(Enum):
    """Which way edges are followed from a node: along them, or against."""

    OUTGOING = 1
    INCOMING = 2


@dataclass(frozen=True, slots=True)
class NodeLabel:
    """A label nodes may have, as ``NodeLabel(0)`` for people."""

    id: int

    def __post_init__(self) -> None:
        _numbered(self.id)


@dataclass(frozen=True, slots=True, init=False)
class EdgeLabel[V]:
    """A label edges have.

    ``EdgeLabel(0)`` is one whose edges carry nothing, and
    ``EdgeLabel(1, fixed.f32)`` one whose edges each carry a float.
    """

    id: int
    value: Fixed[V] | None
    """The type of what its edges carry, if they do."""

    @overload
    def __init__(self: "EdgeLabel[None]", id: int) -> None: ...
    @overload
    def __init__(self, id: int, value: Fixed[V]) -> None: ...
    def __init__(self, id: int, value: Fixed[Any] | None = None) -> None:
        object.__setattr__(self, "id", _numbered(id))
        object.__setattr__(self, "value", value)

    def carried(self) -> Fixed[V]:
        """The type of what its edges carry."""
        if self.value is None:
            raise TypeError(f"edges of label {self.id} carry nothing")
        return self.value


@dataclass(frozen=True, slots=True)
class Property[V]:
    """Something nodes may have a value of, as ``Property(0, fixed.u32)``."""

    id: int
    value: Fixed[V]

    def __post_init__(self) -> None:
        _numbered(self.id)


@dataclass(frozen=True, slots=True)
class Step:
    """One hop of a walk: the edges it follows from each node it comes to."""

    label: EdgeLabel[Any]
    direction: Direction = Direction.OUTGOING

"""Typed maps, with the layout of ``oleaph-data``'s ``Map``."""

from copy import copy
from dataclasses import dataclass
from typing import Any, TypedDict

from ._keys import escaped
from .errors import DecodeError
from .t import KeyType, ValueType

_PLOT = b"\xff"
"""What starts a plot: see ``oleaph-data``'s ``Map::in_plot``."""

_LAST = b"\xff"
"""The last byte there is: no bytes that start with it come after others."""


class Bounds[K](TypedDict, total=False):
    """The keys a range covers.

    Those from ``ge``, or after ``gt``, and to ``le``, or before ``lt``; or
    else those that start with ``prefix``, as a ``str`` does, or as a tuple
    does with its first parts. With none it covers all.
    """

    ge: K
    gt: K
    le: K
    lt: K
    prefix: K | tuple[Any, ...]


class RangeOptions[K](Bounds[K], total=False):
    """Which entries of a map a range reads: those within the bounds.

    They come in key order, or against it when ``reverse`` is true; the first
    ``limit`` of them in that order, or all.
    """

    limit: int | None
    reverse: bool


_BOUNDS = frozenset(Bounds.__annotations__)


@dataclass(frozen=True, slots=True)
class Span:
    """The keys a range covers, as bytes: no ``end`` past the last key."""

    start: bytes
    end: bytes | None


class Map[K, V]:
    """The map named ``name``, of keys and values of the types given.

    ::

        scores = Map("scores", t.tuple(t.text, t.u32), t.i64)

    It holds no data itself: it says where a space keeps its keys, and how
    they and their values lie as bytes. Every program that defines it alike
    reads and writes the same data.
    """

    __slots__ = ("_key", "name", "prefix", "value")

    def __init__(self, name: str, key: KeyType[K], value: ValueType[V]) -> None:
        self.name = name
        self.prefix = escaped(name.encode())
        self._key = key.key
        self.value = value.value

    @staticmethod
    def whole[Q, W](key: KeyType[Q], value: ValueType[W]) -> "Map[Q, W]":
        """The map of every key there is, those of the named maps included."""
        whole = Map("", key, value)
        whole.prefix = b""
        return whole

    def in_plot[P](self, type: KeyType[P], plot: P) -> "Map[K, V]":
        """This map within the plot ``plot``, whose keys always share a shard."""
        moved = copy(self)
        moved.prefix = _PLOT + escaped(type.key.encode(plot)) + self.prefix
        return moved

    def key(self, key: K) -> bytes:
        """The bytes of ``key`` in this map."""
        return self.prefix + self._key.encode(key)

    def read_key(self, data: bytes) -> K:
        """The key ``data`` holds, if it lies in this map."""
        if not data.startswith(self.prefix):
            raise DecodeError("the key is of another map")
        return self._key.decode(data[len(self.prefix) :])

    def span(self, bounds: Bounds[K]) -> Span | None:
        """The keys ``bounds`` cover, or ``None`` when they cover none."""
        if "prefix" in bounds:
            if len(_BOUNDS & bounds.keys()) > 1:
                raise TypeError("prefix is given with another bound")
            start = self.prefix + self._key.encode_start(bounds["prefix"])
            return Span(start, _past(start))
        start = self._bound(bounds, at="ge", after="gt", or_else=self.prefix)
        end = self._bound(bounds, at="lt", after="le", or_else=_past(self.prefix))
        if end is not None and end <= start:
            return None
        return Span(start, end)

    def _bound[E](self, bounds: Any, *, at: str, after: str, or_else: E) -> bytes | E:
        """The bound one of two names gives, at a key or just after it."""
        if at in bounds and after in bounds:
            raise TypeError(f"both {at} and {after} are given")
        if at in bounds:
            return self.key(bounds[at])
        return self.key(bounds[after]) + b"\x00" if after in bounds else or_else


def _past(start: bytes) -> bytes | None:
    """Where the bytes that start with ``start`` end, if anything comes after."""
    kept = start.rstrip(_LAST)
    return kept[:-1] + bytes([kept[-1] + 1]) if kept else None

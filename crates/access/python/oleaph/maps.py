"""Typed maps, with the layout of ``oleaph-data``'s ``Map``."""

from dataclasses import dataclass
from typing import Any, TypedDict

from ._keys import Key, escaped
from ._values import Value
from .malformed import Malformed

_PLOT = b"\xff"
"""What starts a plot: see ``oleaph-data``'s ``Map::in_plot``."""

_PAST_PREFIX = b"\x02"
"""What ends a named prefix, raised by one: the end of all its keys."""


class Bounds[K](TypedDict, total=False):
    """The keys a range covers: from ``ge``, or past ``gt``, on, and before
    ``lt``, or up to ``le``. A side left out has no bound.
    """

    ge: K
    gt: K
    le: K
    lt: K


@dataclass(frozen=True, slots=True)
class Span:
    """The keys a range covers, as bytes: no ``end`` past the last key."""

    start: bytes
    end: bytes | None


class Map[K, V]:
    """The keys of type ``K`` under a prefix, holding values of type ``V``.

    ``Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64)`` is
    one whose name is its prefix, and ``Map.whole(keys.raw, values.bytes)``
    one of every key.
    """

    __slots__ = ("_key", "prefix", "value")

    def __init__(self, prefix: bytes, key: Key[K], value: Value[V]) -> None:
        self.prefix = prefix
        self._key = key
        self.value = value

    @staticmethod
    def named[Q, W](name: str, key: Key[Q], value: Value[W]) -> "Map[Q, W]":
        """The map named ``name``: its keys follow the escaped name."""
        return Map(escaped(name.encode()), key, value)

    @staticmethod
    def whole[Q, W](key: Key[Q], value: Value[W]) -> "Map[Q, W]":
        """The map of every key, with no prefix."""
        return Map(b"", key, value)

    def in_plot[P](self, kind: Key[P], plot: P) -> "Map[K, V]":
        """This map within the plot ``plot``, whose keys always share a shard."""
        prefix = _PLOT + escaped(kind.encode(plot)) + self.prefix
        return Map(prefix, self._key, self.value)

    def key(self, key: K) -> bytes:
        """The bytes of ``key`` in this map."""
        return self.prefix + self._key.encode(key)

    def read_key(self, data: bytes) -> K:
        """The key ``data`` holds, if it lies in this map."""
        if not data.startswith(self.prefix):
            raise Malformed("the key is of another map")
        return self._key.decode(data[len(self.prefix) :])

    def span(self, bounds: Bounds[K]) -> Span | None:
        """The keys ``bounds`` cover, or ``None`` when they cover none."""
        start = self._bound(bounds, at="ge", after="gt", or_else=self.prefix)
        end = self._bound(bounds, at="lt", after="le", or_else=self._past())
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

    def _past(self) -> bytes | None:
        return self.prefix[:-1] + _PAST_PREFIX if self.prefix else None

"""Writes to maps, gathered to apply as one."""

from enum import IntEnum
from typing import Self

from ._frame import sized
from ._values import Counter
from .maps import Map


class _Act(IntEnum):
    """The writes a frame can hold, by the tag ``driver/src/frame.rs`` reads."""

    PUT = 0
    REMOVE = 1
    INSERT = 2
    ADD = 3
    ADD_WITHIN = 4


class _Writes:
    """Puts and removes, as both kinds of batch take them."""

    __slots__ = ("_frame", "_size")

    def __init__(self) -> None:
        self._frame = bytearray()
        self._size = 0

    def _act(self, act: _Act, key: bytes, rest: bytes = b"") -> Self:
        self._size += 1
        self._frame.append(act)
        self._frame += sized(key)
        self._frame += rest
        return self

    def put[K, V](self, map: Map[K, V], key: K, value: V) -> Self:
        """Sets ``key`` of ``map`` to ``value``, whatever it held."""
        return self._act(_Act.PUT, map.key(key), sized(map.value.encode(value)))

    def remove[K, V](self, map: Map[K, V], key: K) -> Self:
        """Removes ``key`` of ``map``."""
        return self._act(_Act.REMOVE, map.key(key))

    def __len__(self) -> int:
        """How many writes it holds."""
        return self._size

    @property
    def frame(self) -> bytes:
        """Its writes as the native side reads them."""
        return bytes(self._frame)


class Batch(_Writes):
    """Puts and removes, applied all or none by ``Namespace.write``.

    It takes one round trip when one shard holds their keys, and is one
    transaction across the shards otherwise.
    """

    __slots__ = ()


class Guarded(_Writes):
    """Writes whose conditions the shard checks as it applies them.

    ``Namespace.run`` applies them all, in order, or, when a condition does
    not hold, none. It takes one round trip, and nothing comes between the
    check and the writes; their keys must all lie on one shard.
    """

    __slots__ = ()

    def insert[K, V](self, map: Map[K, V], key: K, value: V) -> Self:
        """Sets ``key`` of ``map`` to ``value`` if it holds nothing.

        Otherwise the whole batch fails as ``Taken``.
        """
        return self._act(_Act.INSERT, map.key(key), sized(map.value.encode(value)))

    def add[K](self, map: Map[K, int], key: K, by: int) -> Self:
        """Adds ``by`` to the counter ``key`` of ``map`` holds, none being zero.

        The batch fails as ``NotAnInteger`` or ``Overflow``.
        """
        return self._act(_Act.ADD, _counter(map, key), _signed(by))

    def add_within[K](self, map: Map[K, int], key: K, by: int, within: range) -> Self:
        """:meth:`add`, failing as ``OutOfBounds`` if the sum left ``within``.

        ``range(0, 101)`` is from 0 to 100: a balance spent only if it is
        enough.
        """
        if not within or within.step != 1:
            raise ValueError(f"{within} is no bounds")
        rest = _signed(by) + _signed(within[0]) + _signed(within[-1])
        return self._act(_Act.ADD_WITHIN, _counter(map, key), rest)


def _signed(value: int) -> bytes:
    """An integer of 64 bits."""
    return value.to_bytes(8, "little", signed=True)


def _counter[K](map: Map[K, int], key: K) -> bytes:
    """The bytes of ``key``, if the values of ``map`` are counters."""
    if not isinstance(map.value, Counter):
        raise TypeError("the map's values are no counters")
    return map.key(key)

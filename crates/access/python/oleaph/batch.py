"""Writes to maps, gathered to apply as one."""

from datetime import timedelta
from enum import IntEnum
from operator import index
from typing import Any, NamedTuple, Self

from ._frame import WIDE, sized
from ._integer import Width
from ._values import Integer
from .maps import Map


class _Act(IntEnum):
    """The writes a frame can hold, by the tag ``driver/src/frame.rs`` reads."""

    PUT = 0
    DELETE = 1
    INSERT = 2
    ADD = 3


class _Stays(IntEnum):
    """What says how long a value put stays, by the tag ``Stays`` there reads."""

    LASTING = 0
    EXPIRING = 1
    AS_BEFORE = 2


_MILLISECOND = timedelta(milliseconds=1)

_SUMS = Width.signed(8).holds
"""What a shard adds with, and to."""


class Batch:
    """Writes applied all or none by ``Space.write``, in the order given.

    ::

        await db.write(Batch().put(names, 1, "Alice").delete(names, 2))

    ``put`` and ``delete`` alone may write anywhere. With an ``insert`` or an
    ``add``, which has a condition, every key of the batch must lie on one
    shard, as the keys of one plot (``Map.in_plot``) do: it fails as
    ``CrossShardError`` otherwise.
    """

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

    def put[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> Self:
        """Sets ``key`` of ``map`` to ``value``, whatever it holds.

        The value lives for ``expires_in`` from the moment it is written, by the
        clock of the database. Then the key holds nothing, and the database
        frees the space. Without it, the value lasts.
        """
        rest = sized(map.value.encode(value)) + _stays(expires_in)
        return self._act(_Act.PUT, map.key(key), rest)

    def insert[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> Self:
        """Sets ``key`` of ``map`` to ``value``, if it holds none.

        It fails as ``AlreadyExistsError`` otherwise. ``expires_in`` is as
        :meth:`put` has it.
        """
        rest = sized(map.value.encode(value)) + _stays(expires_in)
        return self._act(_Act.INSERT, map.key(key), rest)

    def add[K](
        self,
        map: Map[K, int],
        key: K,
        by: int,
        *,
        min: int | None = None,
        max: int | None = None,
    ) -> Self:
        """Adds ``by`` to the integer ``key`` of ``map`` holds, or to zero.

        It fails as ``OutOfRangeError`` when the sum would be less than ``min``
        or more than ``max``, or what the type of the map's values holds. The
        sum lives as long as the integer would have.
        """
        if not isinstance(map.value, Integer):
            raise TypeError("the map's values are no integers")
        holds = map.value.holds
        least = _nearest(holds[0] if min is None else min)
        most = _nearest(holds[-1] if max is None else max)
        if least > most:
            raise ValueError(f"nothing lies from {least} to {most}")
        rest = [each.to_bytes(8, "little", signed=True) for each in (by, least, most)]
        return self._act(_Act.ADD, map.key(key), b"".join(rest))

    def delete[K, V](self, map: Map[K, V], key: K) -> Self:
        """Deletes ``key`` of ``map``, if it holds anything."""
        return self._act(_Act.DELETE, map.key(key))

    def __len__(self) -> int:
        """How many writes it holds."""
        return self._size

    def __bytes__(self) -> bytes:
        """Its writes as the native side reads them."""
        return bytes(self._frame)


def replacement[K, V](map: Map[K, V], key: K, value: V) -> bytes:
    """The write of a value that lives as long as the one it replaces would have."""
    parts = sized(map.key(key)), sized(map.value.encode(value))
    return bytes([_Act.PUT, *b"".join(parts), _Stays.AS_BEFORE])


class Expiring[V](NamedTuple):
    """A value, and how much longer it is there: ``None`` if it lasts."""

    value: V
    expires_in: timedelta | None


def expiring[V](map: Map[Any, V], held: bytes) -> Expiring[V]:
    """The value that ``held`` is of ``map``, after how much longer it is there."""
    if held[0] == _Stays.LASTING:
        return Expiring(map.value.decode(held[1:]), None)
    (millis,) = WIDE.unpack_from(held, 1)
    left = timedelta(milliseconds=min(millis, timedelta.max // _MILLISECOND))
    return Expiring(map.value.decode(held[1 + WIDE.size :]), left)


def _stays(expires_in: timedelta | None) -> bytes:
    """What says that a value lives for ``expires_in``, or lasts."""
    if expires_in is None:
        return bytes([_Stays.LASTING])
    if expires_in < timedelta():
        raise ValueError(f"expires_in is {expires_in}, which is less than nothing")
    # In whole milliseconds, no shorter than it is.
    millis = -(-expires_in // _MILLISECOND)
    return bytes([_Stays.EXPIRING]) + WIDE.pack(millis)


def _nearest(value: int) -> int:
    """The integer nearest to ``value`` that a sum may be."""
    return sorted((_SUMS[0], index(value), _SUMS[-1]))[1]

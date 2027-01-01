# Made of ../cached.py by scripts/sync.py: change that one.
"""Reads that are answered from copies kept in the program."""

from collections.abc import Sequence
from typing import TYPE_CHECKING

from oleaph._frame import Reader, sized
from oleaph._told import Told
from oleaph._window import read_value
from oleaph.maps import Map

if TYPE_CHECKING:
    from . import _native


class CachedSpace:
    """Reads of a space's maps that keep a copy of what they read.

    They are as ``Space`` has them, but the next that asks for the same key gets
    it in microseconds, and no node is asked::

        settings = db.cached.get(tenants, tenant_id)

    A copy goes as soon as the shard tells that somebody wrote the key. Word of
    that takes about as long as an answer does, so for that moment a read may
    still get the value before. While a shard cannot be reached, its copies are
    good for 20 seconds. What this program wrote through the same cluster, it
    reads at once.

    So it is for what is read far more often than it is written, where a value
    from just before will do. To read and then write by what was read, use
    ``Space.update`` or ``Space.transact``.

    The copies of a cluster share the ``cache_bytes`` that it was joined with.
    Where those do not do, the copies go that are used the least for their size.
    """

    __slots__ = ("_space", "_told")

    def __init__(self, told: Told, space: "_native.Space") -> None:
        self._told = told
        self._space = space

    def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none."""
        read = self._read("get", map, [key])
        return read_value(map, read.held())

    def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order.

        Those of which there is no copy are read one by one, all at once.
        """
        read = self._read("get_many", map, keys)
        return [read_value(map, read.held()) for _ in keys]

    def _read[K, V](self, operation: str, map: Map[K, V], keys: Sequence[K]) -> Reader:
        asked = b"".join([sized(map.key(key)) for key in keys])
        copies = self._space.copies(asked)
        if copies is None:
            with self._told.call(operation, map):
                copies = self._space.cached(asked)
        return Reader(copies)

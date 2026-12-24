"""A cluster joined, and typed reads and writes of its namespaces."""

import asyncio
from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Iterable,
    Iterator,
    Sequence,
)
from inspect import isawaitable
from os import PathLike, fspath
from types import TracebackType
from typing import Self, Unpack, cast

from . import _native
from ._frame import Reader, sized
from ._value import Parameter
from .batch import Batch, Guarded
from .errors import Contended, Outdated
from .graph import Graph
from .maps import Bounds, Map
from .query import Answer, decode_answer, encode_gql, encode_sql

_TRIES = 96
_FIRST_PAUSE = 0.001
_MOST_PAUSE = 0.1
"""How many times a change is tried before it gives up as ``Contended``, and
the pauses between, in seconds, doubled up to the most: as the Rust client's
``Direct::change``.
"""


def client_key(dir: str | PathLike[str]) -> str:
    """The public key of the client whose secret is in ``dir``.

    It is made when there is none. A node takes it as ``--client``.
    """
    return _native.client_key(fspath(dir))


async def connect(
    dir: str | PathLike[str],
    *,
    peers: Iterable[str] = (),
    charters: Iterable[str | PathLike[str]] = (),
) -> "Cluster":
    """Joins a cluster.

    ``dir`` is where the client keeps its secret, made when there is none: the
    nodes let it in by the key :func:`client_key` gives. ``peers`` are the
    nodes it asks first where the shards are, each ``<id>=<addr>,<key>``, and
    ``charters`` the files of the charters it believes, of Byzantine fault
    tolerant namespaces or of the global registry that names them.
    """
    files = [fspath(charter) for charter in charters]
    return Cluster(await _native.connect(fspath(dir), [*peers], files))


class Cluster:
    """A cluster joined.

    Calls share its connections, so a program needs one, used on the event loop
    it was joined on. ``async with`` leaves it at the end::

        async with await oleaph.connect("client", peers=[...]) as cluster:
            db = await cluster.namespace()
    """

    __slots__ = ("_inner",)

    def __init__(self, native: _native.Cluster) -> None:
        self._inner = native

    async def namespace(self, name: str = "default") -> "Namespace":
        """The namespace named ``name``."""
        return Namespace(await self._inner.namespace(name))

    def close(self) -> None:
        """Leaves the cluster.

        Calls under way finish, and later ones fail as ``Closed``.
        """
        self._inner.close()

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        self.close()


class Namespace:
    """Typed reads and writes of the maps in one namespace, and its graph.

    Giving up a call, as ``asyncio.timeout`` does, does not call it back: a
    write given up may still apply.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: _native.Namespace) -> None:
        self._inner = native

    def graph(self) -> Graph:
        """The namespace's graph."""
        return Graph(self._inner)

    async def gql(self, query: str, /, **parameters: Parameter) -> Answer:
        """What the namespace's graph answers ``query``, in GQL (ISO/IEC 39075).

        The query's parameters ``$name`` are the values of ``parameters``::

            query = "MATCH (p:Person) WHERE p.age > $age RETURN p.name AS name"
            answer = await db.gql(query, age=30)
            answer.rows  # [("Alice",), ...]

        It sees the graph as of one moment, whichever shards hold it. One that
        changes the graph makes all its changes at one moment, or none. Give
        what comes from outside as a parameter, never as a part of ``query``. A
        query that is not valid or not supported fails as ``Invalid``, and one
        that fails over the values it finds as ``Faulted``.
        """
        return await self._query(encode_gql(query, parameters))

    async def sql(self, query: str, /, *parameters: Parameter) -> Answer:
        """What the namespace's graph answers ``query``, in SQL.

        The query's parameters ``$1``, ``$2``, … are ``parameters`` in order::

            answer = await db.sql("SELECT name FROM person WHERE age > $1", 30)

        Each label is a table: one of nodes has their properties as its
        columns, and one of edges has ``id``, ``src`` and ``dst`` too. It
        answers, changes the graph and fails as :meth:`gql` does.
        """
        return await self._query(encode_sql(query, parameters))

    async def _query(self, asked: bytes) -> Answer:
        return decode_answer(Reader(await self._inner.query(asked)))

    async def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds: one round trip."""
        return _value(map, await self._inner.get(map.key(key)))

    async def get_all[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order.

        It takes one round trip to each shard they lie on, read at one version
        of it.
        """
        asked = b"".join([sized(map.key(key)) for key in keys])
        read = Reader(await self._inner.get_all(asked))
        return [_value(map, read.held()) for _ in keys]

    async def range[K, V](
        self, map: Map[K, V], **bounds: Unpack[Bounds[K]]
    ) -> list[tuple[K, V]]:
        """The entries of ``map`` within ``bounds``, in key order.

        ``ge``, ``gt``, ``le`` and ``lt`` are the bounds, as
        ``db.range(scores, ge=("alice", 0), lt=("bob", 0))``. The entries are
        read at one version of the shard that holds them: one round trip, and
        one more to each further shard they lie on. For more entries than fit
        in memory, see :meth:`entries`.
        """
        span = map.span(bounds)
        if span is None:
            return []
        read = Reader(await self._inner.range(span.start, span.end))
        return [*_entries(map, read)]

    async def entries[K, V](
        self, map: Map[K, V], **bounds: Unpack[Bounds[K]]
    ) -> AsyncIterator[tuple[K, V]]:
        """The entries :meth:`range` reads, a page of about a megabyte at a time.

        Each page is read as its entries are taken, at a version of its own, so
        a write meanwhile may show in a later page.
        """
        span = map.span(bounds)
        start = None if span is None else span.start
        end = None if span is None else span.end
        while start is not None:
            page = Reader(await self._inner.page(start, end))
            start = page.held()
            for entry in _entries(map, page):
                yield entry

    async def write(self, batch: Batch) -> None:
        """Applies ``batch``, all of it or none.

        It takes one round trip when one shard holds its keys, and is one
        transaction across the shards otherwise.
        """
        await self._inner.write(batch.frame)

    async def run(self, guarded: Guarded) -> None:
        """Applies ``guarded`` as its shard applies it: one round trip.

        It applies all of it or, when a condition does not hold, none.
        """
        await self._inner.run(guarded.frame)

    async def change[K, V](
        self,
        map: Map[K, V],
        key: K,
        decide: Callable[[V | None], V | None | Awaitable[V | None]],
    ) -> V | None:
        """Gives ``key`` of ``map`` the value ``decide`` makes of the one it holds.

        ``None`` is no value: a key that held none, or one to remove. What the
        key holds in the end is returned. If another write to the key came
        between, ``decide`` is asked again about the new value.

        It takes two round trips a try, one to read and one to write, or one
        when the value is to stay as it is. A decision the shard can make
        itself, as adding to a counter within bounds or writing only an absent
        key, takes one as a :class:`Guarded` batch. ``decide`` may be ``async``
        and may run several times, so it should depend on its input alone.
        """
        place = map.key(key)
        rest = _FIRST_PAUSE
        for _ in range(_TRIES):
            look = await self._inner.look(place)
            held = look.held()
            decided = decide(_value(map, held))
            value = cast("V | None", await decided if isawaitable(decided) else decided)
            if held == (None if value is None else map.value.encode(value)):
                return value
            write = Guarded()
            if value is None:
                write.remove(map, key)
            else:
                write.put(map, key, value)
            try:
                await look.run(write.frame)
            except Outdated:
                await asyncio.sleep(rest)
                rest = min(rest * 2, _MOST_PAUSE)
            else:
                return value
        raise Contended("other writes came first")


def _value[K, V](map: Map[K, V], held: bytes | None) -> V | None:
    """The value of ``map`` that ``held`` is, if it is one."""
    return None if held is None else map.value.decode(held)


def _entries[K, V](map: Map[K, V], read: Reader) -> Iterator[tuple[K, V]]:
    """The entries of ``map`` that ``read`` holds."""
    while read.more:
        yield map.read_key(read.bytes()), map.value.decode(read.bytes())

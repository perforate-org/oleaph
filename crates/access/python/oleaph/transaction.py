"""Reads and writes of any keys of a space, made as one."""

import asyncio
from collections.abc import Awaitable, Callable, Sequence
from datetime import timedelta
from inspect import isawaitable
from typing import Unpack, cast, override

from . import _ask, _native
from ._again import Outrun
from ._frame import Reader, sized
from ._told import Told
from ._value import QueryParameter
from ._window import encode_window, entries
from .batch import Batch
from .errors import ConflictError
from .graph import GraphChanges
from .maps import Map, RangeOptions
from .query import QueryResult, decode_result

type _Held = list[bytes | None]


class _Gets:
    """Keys to read in one call, and who waits for the values of which."""

    __slots__ = ("keys", "waiting")

    def __init__(self) -> None:
        self.keys: list[bytes] = []
        self.waiting: list[tuple[int, asyncio.Future[_Held]]] = []

    def settle(self, answered: asyncio.Future[bytes | None]) -> None:
        """Gives each who waits what it asked for of what was ``answered``."""
        failed = answered.exception()
        read = None if failed else Reader(answered.result())
        for count, waiter in self.waiting:
            held = [] if read is None else [read.held() for _ in range(count)]
            if waiter.done():
                continue
            if failed is None:
                waiter.set_result(held)
            else:
                waiter.set_exception(failed)


class TransactionGraph(GraphChanges):
    """The graph of a space as a transaction changed it.

    A change that fails, as one that a constraint forbids, does nothing, and the
    transaction may go on. A node of more than 16,384 edges is too large to
    remove or to make one with another here.
    """

    __slots__ = ("_ask",)

    def __init__(self, ask: Callable[[bytes], Awaitable[bytes | None]]) -> None:
        self._ask = ask

    @override
    def _query(self, asked: bytes) -> Awaitable[bytes | None]:
        return self._ask(asked)


class Transaction:
    """What the function given to :meth:`Space.transact` reads and writes with.

    It is good until that function returns.
    """

    __slots__ = (
        "_begun",
        "_conflict",
        "_ended",
        "_gets",
        "_space",
        "_told",
        "_writes",
    )

    def __init__(self, space: _native.Space, told: Told) -> None:
        self._space = space
        self._told = told
        self._begun: _native.Transaction | None = None
        self._writes = Batch()
        self._gets: _Gets | None = None
        self._conflict: ConflictError | None = None
        self._ended = False

    async def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none.

        Reads asked for together, as by ``asyncio.gather``, take one round trip.
        """
        [value] = await self.get_many(map, [key])
        return value

    async def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order."""
        self._check()
        places = [sized(map.key(key)) for key in keys]
        loop = asyncio.get_running_loop()
        if self._gets is None:
            self._gets = _Gets()
            loop.call_soon(self._send, self._gets)
        waiter: asyncio.Future[_Held] = loop.create_future()
        self._gets.keys += places
        self._gets.waiting.append((len(places), waiter))
        held = await self._noting(waiter)
        return [None if value is None else map.value.decode(value) for value in held]

    async def range[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> list[tuple[K, V]]:
        """The entries of ``map`` that ``options`` ask for, in key order.

        They are as :meth:`Space.range` reads them. A key that another adds among
        them meanwhile counts as a change of what was read.
        """
        self._check()
        asked = encode_window(map, options)
        if asked is None:
            return []
        self._send(self._gets)
        with self._told.call("range", map):
            came = self._native().range(self._taken(), asked)
            read = Reader(await self._noting(came))
        return [*entries(map, read)]

    def put[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> None:
        """Sets ``key`` of ``map`` to ``value`` when the transaction commits.

        ``expires_in`` counts from then.
        """
        self._check()
        self._send(self._gets)
        self._writes.put(map, key, value, expires_in=expires_in)

    def delete[K, V](self, map: Map[K, V], key: K) -> None:
        """Deletes ``key`` of ``map`` when the transaction commits."""
        self._check()
        self._send(self._gets)
        self._writes.delete(map, key)

    @property
    def graph(self) -> GraphChanges:
        """The space's graph, with what the transaction changed in it.

        What it changes there is made with the changes of keys, or not at all::

        async def order(tx: oleaph.Transaction) -> None:
            id = await tx.graph.add_node(["Order"])
            tx.put(orders, id, details)
        """
        return TransactionGraph(self._query)

    async def gql(self, query: str, /, **parameters: QueryParameter) -> QueryResult:
        """What the graph answers ``query``, as :meth:`Space.gql` does."""
        return decode_result(Reader(await self._query(_ask.gql(query, parameters))))

    async def sql(self, query: str, /, *parameters: QueryParameter) -> QueryResult:
        """What the graph answers ``query``, as :meth:`Space.sql` does."""
        return decode_result(Reader(await self._query(_ask.sql(query, parameters))))

    async def _query(self, asked: bytes) -> bytes | None:
        """What the graph answers to the statement that ``asked`` lays out."""
        self._check()
        self._send(self._gets)

        def query(asked: bytes) -> Awaitable[bytes | None]:
            return self._noting(self._native().query(self._taken(), asked))

        return await self._told.ask(query, asked)

    def _check(self) -> None:
        if self._ended:
            raise RuntimeError(
                "the transaction has ended: await all that it reads before you return"
            )

    def _native(self) -> _native.Transaction:
        """The native side of it, begun by the first read."""
        if self._begun is None:
            self._begun = self._space.transact()
        return self._begun

    def _taken(self) -> bytes:
        """What was written since the last call, which goes with the next."""
        writes, self._writes = self._writes, Batch()
        return bytes(writes)

    def _send(self, gets: _Gets | None) -> None:
        """Reads the keys of ``gets``, unless that is done."""
        if gets is None or gets is not self._gets:
            return
        self._gets = None
        telling = self._told.call("get_many")
        came = self._native().get_many(self._taken(), b"".join(gets.keys))
        came.add_done_callback(gets.settle)
        came.add_done_callback(telling.settle)

    async def _noting[T](self, call: Awaitable[T]) -> T:
        """What ``call`` answers. A conflict is noted, whoever catches it."""
        try:
            return await call
        except ConflictError as error:
            self._conflict = self._conflict or error
            raise

    async def _commit(self) -> None:
        """Makes the writes, if what was read still stands."""
        self._ended = True
        if self._conflict is not None:
            raise self._conflict
        writes = self._taken()
        if self._begun is None and not writes:
            return
        with self._told.call("commit"):
            if self._begun is None:
                await self._space.write(writes)
            else:
                await self._noting(self._begun.commit(writes))

    async def _outrun(self) -> ConflictError | None:
        """Why what failed in the transaction means nothing, if it does.

        What it read did not stand at one moment then, or does no more.
        """
        committed, self._ended = self._ended, True
        if self._conflict is None and self._begun is not None and not committed:
            await asyncio.gather(
                self._noting(self._begun.verify()), return_exceptions=True
            )
        return self._conflict


class Attempt(Transaction):
    """A transaction that the client ends itself."""

    __slots__ = ()

    async def make[T](
        self, run: Callable[[Transaction], T | Awaitable[T]]
    ) -> T | Outrun:
        """What ``run`` returns, if what it read and wrote was made as one."""
        try:
            came = run(self)
            value = cast("T", await came if isawaitable(came) else came)
            await self._commit()
        except Exception:
            why = await self._outrun()
            if why is None:
                raise
            return Outrun(why)
        return value

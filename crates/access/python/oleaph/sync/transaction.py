# Made of ../transaction.py by scripts/sync.py: change that one.
"""Reads and writes of any keys of a space, made as one."""

from collections.abc import Callable, Sequence
from contextlib import suppress
from datetime import timedelta
from typing import Unpack, override

from oleaph import _ask
from oleaph._frame import Reader, sized
from oleaph._told import Told
from oleaph._value import QueryParameter
from oleaph._window import encode_window, entries
from oleaph.batch import Batch
from oleaph.errors import ConflictError
from oleaph.maps import Map, RangeOptions
from oleaph.query import QueryResult, decode_result

from . import _native
from ._again import Outrun
from ._asking import ask
from ._await import Gets, settled
from .graph import GraphChanges


class TransactionGraph(GraphChanges):
    """The graph of a space as a transaction changed it.

    A change that fails, as one that a constraint forbids, does nothing, and the
    transaction may go on. A node of more than 16,384 edges is too large to
    remove or to make one with another here.
    """

    __slots__ = ("_ask",)

    def __init__(self, ask: Callable[[bytes], bytes | None]) -> None:
        self._ask = ask

    @override
    def _query(self, asked: bytes) -> bytes | None:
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
        self._gets = Gets(self._going_on, told)
        self._conflict: ConflictError | None = None
        self._ended = False

    def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none.

        Each call is a round trip: :meth:`get_many` takes one for many keys.
        """
        [value] = self.get_many(map, [key])
        return value

    def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order."""
        self._check()
        places = [sized(map.key(key)) for key in keys]
        held = self._noting(lambda: self._gets.of(places))
        return [None if value is None else map.value.decode(value) for value in held]

    def range[K, V](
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
        self._gets.send()
        with self._told.call("range", map):
            begun, writes = self._going_on()
            read = Reader(self._noting(lambda: begun.range(writes, asked)))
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
        self._gets.send()
        self._writes.put(map, key, value, expires_in=expires_in)

    def delete[K, V](self, map: Map[K, V], key: K) -> None:
        """Deletes ``key`` of ``map`` when the transaction commits."""
        self._check()
        self._gets.send()
        self._writes.delete(map, key)

    @property
    def graph(self) -> GraphChanges:
        """The space's graph, with what the transaction changed in it.

        What it changes there is made with the changes of keys, or not at all::

        def order(tx: oleaph.sync.Transaction) -> None:
            id = tx.graph.add_node(["Order"])
            tx.put(orders, id, details)
        """
        return TransactionGraph(self._query)

    def gql(self, query: str, /, **parameters: QueryParameter) -> QueryResult:
        """What the graph answers ``query``, as :meth:`Space.gql` does."""
        return decode_result(Reader(self._query(_ask.gql(query, parameters))))

    def sql(self, query: str, /, *parameters: QueryParameter) -> QueryResult:
        """What the graph answers ``query``, as :meth:`Space.sql` does."""
        return decode_result(Reader(self._query(_ask.sql(query, parameters))))

    def _query(self, asked: bytes) -> bytes | None:
        """What the graph answers to the statement that ``asked`` lays out."""
        self._check()
        self._gets.send()

        def query(asked: bytes) -> bytes | None:
            begun, writes = self._going_on()
            return self._noting(lambda: begun.query(writes, asked))

        return ask(self._told, query, asked)

    def _check(self) -> None:
        if self._ended:
            raise RuntimeError(
                "the transaction has ended: it reads nothing after the function returned"
            )

    def _going_on(self) -> tuple[_native.Transaction, bytes]:
        """The native side of it, begun by the first read.

        What was written since the last call goes with the next.
        """
        if self._begun is None:
            self._begun = self._space.transact()
        return self._begun, self._taken()

    def _taken(self) -> bytes:
        """What was written since the last call."""
        writes, self._writes = self._writes, Batch()
        return bytes(writes)

    def _noting[T](self, call: Callable[[], T]) -> T:
        """What ``call`` answers. A conflict is noted, whoever catches it."""
        try:
            return call()
        except ConflictError as error:
            self._conflict = self._conflict or error
            raise

    def _commit(self) -> None:
        """Makes the writes, if what was read still stands."""
        self._ended = True
        if self._conflict is not None:
            raise self._conflict
        writes = self._taken()
        if self._begun is None and not writes:
            return
        with self._told.call("commit"):
            begun = self._begun
            if begun is None:
                self._space.write(writes)
            else:
                self._noting(lambda: begun.commit(writes))

    def _outrun(self) -> ConflictError | None:
        """Why what failed in the transaction means nothing, if it does.

        What it read did not stand at one moment then, or does no more.
        """
        committed, self._ended = self._ended, True
        if self._conflict is None and self._begun is not None and not committed:
            with suppress(Exception):
                self._noting(self._begun.verify)
        return self._conflict


class Attempt(Transaction):
    """A transaction that the client ends itself."""

    __slots__ = ()

    def make[T](self, run: Callable[[Transaction], T]) -> T | Outrun:
        """What ``run`` returns, if what it read and wrote was made as one."""
        try:
            value = settled(run(self))
            self._commit()
        except Exception:
            why = self._outrun()
            if why is None:
                raise
            return Outrun(why)
        return value

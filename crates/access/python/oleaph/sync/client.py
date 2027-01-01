# Made of ../client.py by scripts/sync.py: change that one.
"""A cluster joined, and typed reads and writes of its spaces."""

from collections.abc import (
    Callable,
    Iterator,
    Sequence,
)
from datetime import timedelta
from types import TracebackType
from typing import Literal, Self, Unpack, override

from oleaph._delete import DELETE, Delete
from oleaph._frame import LONG, Reader, sized
from oleaph._trace import told
from oleaph._window import encode_window, entries, read_value
from oleaph.batch import Batch, Expiring, expiring, replacement
from oleaph.errors import ConflictError
from oleaph.maps import Map, RangeOptions

from . import _native
from ._again import Outrun, retried
from ._await import settled
from .cached import CachedSpace
from .graph import SpaceView
from .live import LiveSpace
from .transaction import Attempt, Transaction

_FORGOTTEN = (
    "the function given to update returned nothing for a key that holds a value: "
    "return the value to keep, or DELETE to delete the key"
)

type _Changed[V] = V | Literal[Delete.DELETE] | None


class Cluster:
    """A cluster joined, by :func:`connect`.

    Calls share its connections, so a program needs one, which its
    threads may share. ``with`` leaves it at the end.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: _native.Cluster) -> None:
        self._inner = native

    def space(self, name: str | None = None) -> "Space":
        """The space named ``name``.

        Without ``name`` it is the one that the URL names, or else ``default``.
        """
        return Space(self._inner.space(name))

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        at: TracebackType | None,
    ) -> None:
        self.close()

    def close(self) -> None:
        """Leaves the cluster.

        Calls under way finish, and later ones fail as ``ClosedError``.
        """
        self._inner.close()


class Space(SpaceView):
    """Typed reads and writes of the maps in one space, and its graph.

    Giving up a call, as ``oleaph.sync.timeout`` does, does not call it back: a
    write given up may still apply.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: _native.Space) -> None:
        super().__init__(native.graph(), told(native.name))
        self._inner = native

    def for_user(self, user: str | None) -> SpaceView:
        """The space's graph as ``user`` may see and change it.

        That is what ``GRANT`` gave them, so a program that answers many users
        need not check who may do what::

            mine = db.for_user(principal_of(session.user_id))
            mine.gql("MATCH (p:Post) RETURN p.title AS title")  # theirs

            anyone = db.for_user(None)
            anyone.gql("MATCH (p:Post) RETURN p.title AS title")

        ``user`` is a principal: the one that signed the user's request, or what
        :func:`principal_of` makes of your own id of them. ``None`` is someone
        who did not sign in. The program says who it is, so it has to know.

        What the user may not see is not there, in no count and with no error.
        A change that was not granted fails as ``RejectedError``, and so does
        each in a Byzantine fault tolerant space, where users change the graph
        through an app. Until the space grants anything, users see all of the
        graph and change none of it.

        It asks nothing, so make one for each request. Maps know no permissions,
        so it has none.
        """
        return SpaceView(self._inner.graph().for_user(user), self._told)

    @property
    @override
    def live(self) -> LiveSpace:
        """Reads and queries whose answers are told again whenever they change.

        ::

            for user in db.live.get(users, "alice"):
                show(user)

        See :class:`Live`.
        """
        return LiveSpace(self._inner)

    @property
    def cached(self) -> CachedSpace:
        """Reads that are answered from copies in the program.

        They are for what is read often and seldom written::

            settings = db.cached.get(tenants, tenant_id)

        The next that asks for the same takes microseconds. See
        :class:`CachedSpace`.
        """
        return CachedSpace(self._told, self._inner)

    def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none."""
        with self._told.call("get", map):
            return read_value(map, self._inner.get(map.key(key)))

    def get_with_expiry[K, V](self, map: Map[K, V], key: K) -> Expiring[V] | None:
        """The value ``key`` of ``map`` holds, and how much longer it is there.

        ::

            session = db.get_with_expiry(sessions, id)
            if session and session.expires_in and session.expires_in < FIVE_MINUTES:
                db.put(sessions, id, session.value, expires_in=HALF_AN_HOUR)

        It is ``None`` if the key holds nothing, and ``expires_in`` is ``None``
        for a value that lasts. One round trip, as :meth:`get`.
        """
        with self._told.call("get_with_expiry", map):
            held = self._inner.get_expiring(map.key(key))
        return None if held is None else expiring(map, held)

    def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order.

        It takes one round trip to each shard they lie on, read at one version
        of it.
        """
        asked = b"".join([sized(map.key(key)) for key in keys])
        with self._told.call("get_many", map):
            read = Reader(self._inner.get_many(asked))
        return [read_value(map, read.held()) for _ in keys]

    def range[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> list[tuple[K, V]]:
        """The entries of ``map`` that ``options`` ask for, in key order.

        ::

            db.range(scores, prefix=("alice",))
            db.range(scores, ge=("alice", 1), lt=("alice", 10))
            db.range(scores, prefix=("alice",), reverse=True, limit=10)

        ``ge``, ``gt``, ``le``, ``lt`` and ``prefix`` are the bounds. The last
        of these reads the last ten entries, the last one first. The entries
        are read at one version of the shard that holds them: one round
        trip, and one more to each further shard they lie on. For more entries
        than fit in memory, see :meth:`scan`.
        """
        asked = encode_window(map, options)
        if asked is None:
            return []
        with self._told.call("range", map):
            read = Reader(self._inner.range(asked))
        return [*entries(map, read)]

    def scan[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> Iterator[tuple[K, V]]:
        """The entries :meth:`range` reads, a page of about a megabyte at a time.

        ``for key, value in db.scan(scores)`` reads each page as its
        entries are taken, at a version of its own, so a write meanwhile may
        show in a later page.
        """
        asked = encode_window(map, options)
        while asked is not None:
            with self._told.call("scan", map):
                page = Reader(self._inner.page(asked))
            asked = page.held()
            yield from entries(map, page)

    def put[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> None:
        """Sets ``key`` of ``map`` to ``value``, whatever it holds.

        ::

            db.put(users, "alice", {"name": "Alice"})
            db.put(sessions, id, user, expires_in=timedelta(minutes=30))

        Once a value expires, its key holds nothing. A later ``put`` without
        ``expires_in`` has it last.
        """
        batch = Batch().put(map, key, value, expires_in=expires_in)
        with self._told.call("put", map):
            self._inner.write(bytes(batch))

    def insert[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> None:
        """Sets ``key`` of ``map`` to ``value``, if it holds none.

        It fails as ``AlreadyExistsError`` otherwise. ``expires_in`` is as
        :meth:`put` has it.
        """
        batch = Batch().insert(map, key, value, expires_in=expires_in)
        with self._told.call("insert", map):
            self._inner.write(bytes(batch))

    def add[K](
        self,
        map: Map[K, int],
        key: K,
        by: int,
        *,
        min: int | None = None,
        max: int | None = None,
    ) -> int:
        """Adds ``by`` to the integer ``key`` of ``map`` holds, or to zero: the sum.

        It fails as ``OutOfRangeError`` when the sum would be less than ``min``
        or more than ``max``, or what the type of the map's values holds. The
        shard adds, so adds made at once all count. The sum lives as long as the
        integer would have.
        """
        batch = Batch().add(map, key, by, min=min, max=max)
        with self._told.call("add", map):
            return Reader(self._inner.write(bytes(batch))).one(LONG)

    def delete[K, V](self, map: Map[K, V], key: K) -> None:
        """Deletes ``key`` of ``map``, if it holds anything."""
        with self._told.call("delete", map):
            self._inner.write(bytes(Batch().delete(map, key)))

    def write(self, batch: Batch) -> None:
        """Applies ``batch``, all of it or none.

        It takes one round trip when one shard holds its keys, and is one
        transaction across the shards otherwise.
        """
        with self._told.call("write", writes=len(batch)):
            self._inner.write(bytes(batch))

    def update[K, V](
        self,
        map: Map[K, V],
        key: K,
        change: Callable[[V | None], _Changed[V]],
        *,
        expires_in: timedelta | None = None,
    ) -> V | None:
        """Gives ``key`` of ``map`` the value ``change`` makes of the one it holds.

        What the key holds in the end is returned::

            db.update(scores, ("alice", 1), lambda held: (held or 0) * 2)

        ``change`` is given ``None`` for a key that holds nothing, and may
        return it to leave the key so. It returns :data:`DELETE` to delete the
        key: ``None`` for a key that holds a value is a ``return`` forgotten,
        and raises ``TypeError``.

        If another write to the key comes between, ``change`` is asked again
        about the new value, so it should depend on its input alone. An update takes two round trips, or one when the value stays
        as it is; :meth:`add` and :meth:`insert` do theirs in one.

        The new value lives as long as the one it replaces would have, or for
        ``expires_in`` from now on.
        """
        place = map.key(key)

        def attempt() -> V | Outrun | None:
            look = self._inner.look(place)
            held = look.held()
            before = read_value(map, held)
            after = settled(change(before))
            if after is None and before is not None:
                raise TypeError(_FORGOTTEN)
            value = None if after is DELETE else after
            alike = held == (None if value is None else map.value.encode(value))
            if alike and (value is None or expires_in is None):
                return value
            if value is None:
                write = bytes(Batch().delete(map, key))
            elif expires_in is None:
                write = replacement(map, key, value)
            else:
                write = bytes(Batch().put(map, key, value, expires_in=expires_in))
            try:
                look.write(write)
            except ConflictError as why:
                return Outrun(why)
            return value

        with self._told.call("update", map):
            return retried(attempt)

    def transact[T](self, run: Callable[[Transaction], T]) -> T:
        """What ``run`` returns, once all that it read and wrote is made as one.

        No other write comes between, and all of its writes are made, or none::

            def pay(tx: oleaph.sync.Transaction) -> None:
                source, target = tx.get_many(accounts, ["alice", "bob"])
                if (source or 0) < 30:
                    raise ValueError("not enough")
                tx.put(accounts, "alice", (source or 0) - 30)
                tx.put(accounts, "bob", (target or 0) + 30)

            db.transact(pay)

        It may read and write any keys of the space, and its graph, with
        ``tx.graph``, ``tx.gql`` and ``tx.sql``. ``tx`` sees what it wrote itself,
        and others see it once ``run`` has returned; if ``run`` raises, nothing is
        written.

        If another write changes what ``run`` read, ``run`` is called again, so
        it should do nothing but read and write with ``tx``. After many tries it
        fails as ``ConflictError``. One that fails as ``UnknownResultError`` may
        have been made or not, and is not tried again.

        To change one key, :meth:`update` is shorter; to write without reading,
        use :meth:`write`.
        """
        with self._told.call("transact"):
            return retried(lambda: Attempt(self._inner, self._told).make(run))

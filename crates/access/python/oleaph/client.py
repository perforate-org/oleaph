"""A cluster joined, and typed reads and writes of its spaces."""

from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Generator,
    Iterable,
    Sequence,
)
from datetime import timedelta
from enum import Enum
from inspect import isawaitable
from os import PathLike, fspath
from typing import Any, Final, Literal, NamedTuple, Unpack, cast, override

from . import _native
from ._again import Outrun, retried
from ._frame import LONG, Reader, sized
from ._trace import told
from ._window import encode_window, entries, read_value
from .batch import Batch, replacement
from .cached import CachedSpace
from .errors import ConflictError
from .graph import SpaceView
from .live import LiveSpace
from .maps import Map, RangeOptions
from .transaction import Attempt, Transaction


class Delete(Enum):
    """The type of :data:`DELETE`."""

    DELETE = "DELETE"


DELETE: Final = Delete.DELETE
"""What the function given to :meth:`Space.update` returns to delete the key."""

_FORGOTTEN = (
    "the function given to update returned nothing for a key that holds a value: "
    "return the value to keep, or DELETE to delete the key"
)

type _Changed[V] = V | Literal[Delete.DELETE] | None
type _Path = str | PathLike[str]


class GeneratedKey(NamedTuple):
    """What :func:`generate_key` returns."""

    key: str
    """What the client goes by: a secret, for ``connect(url, key=...)``."""
    public_key: str
    """What a node lets it in by, as ``--client``."""


def generate_key() -> GeneratedKey:
    """A new key for a client."""
    return GeneratedKey(*_native.new_key())


def public_key(*, key: str | None = None, key_dir: _Path | None = None) -> str:
    """The public key that a node lets a client in by, as ``--client``.

    The client is the one that :func:`connect` joins as, given the same.
    """
    return _native.public_key(key, _path(key_dir))


def principal_of(id: str) -> str:
    """The principal of the user whom your program knows as ``id``.

    It is for a program that signs its users in itself: ``GRANT`` and
    :meth:`Space.for_user` go by principals::

        owner = principal_of(session.user_id)  # "g6dxd-...-wqg", the same each time
        await db.gql("INSERT (:Post {title: $title, owner: $owner})", title=t, owner=owner)

    ``MSG_CALLER()`` in a permission is this text. No key goes with it, so nobody
    can sign a request as that user.
    """
    return _native.principal_of(id)


def connect(
    url: str | None = None,
    *,
    key: str | None = None,
    key_dir: _Path | None = None,
    charters: Iterable[_Path] = (),
    cache_bytes: int | None = None,
) -> "Connecting":
    """Joins a cluster, and leaves it at the end of an ``async with``.

    ::

        async with oleaph.connect("oleaph://...@127.0.0.1:7000", key=key) as cluster:
            db = await cluster.space()

    ``cluster = await oleaph.connect(...)`` joins one until its ``close``.

    ``url`` is what a node prints as it starts,
    ``oleaph://<id>@<host>:<port>/<space>``: more nodes may follow the first,
    each after a comma, and the space may be left out. Without ``url`` it is
    the environment variable ``OLEAPH_URL``.

    ``key`` is the client's secret key, as :func:`generate_key` makes one.
    ``key_dir`` is a directory to keep one in instead, made when there is none.
    Without either it is the environment variable ``OLEAPH_KEY``.

    ``charters`` are the files of the charters it believes, of Byzantine fault
    tolerant spaces or of the global registry that names them. With one,
    ``url`` may be left out, for those spaces.

    ``cache_bytes`` is how many bytes the copies may take that ``Space.cached``
    keeps: 16 MiB without it. About 1 KiB of that goes with each copy, however
    small it is.
    """
    files = [fspath(charter) for charter in charters]
    return Connecting(url, key, _path(key_dir), files, cache_bytes)


def _path(path: _Path | None) -> str | None:
    return None if path is None else fspath(path)


class Connecting:
    """What :func:`connect` returns: to await, or to enter."""

    __slots__ = ("_asked", "_cluster")

    def __init__(
        self,
        url: str | None,
        key: str | None,
        key_dir: str | None,
        charters: list[str],
        cache: int | None,
    ) -> None:
        self._asked = (url, (key, key_dir), charters, cache)
        self._cluster: Cluster | None = None

    async def _join(self) -> "Cluster":
        return Cluster(await _native.connect(*self._asked))

    def __await__(self) -> Generator[Any, Any, "Cluster"]:
        return self._join().__await__()

    async def __aenter__(self) -> "Cluster":
        self._cluster = await self._join()
        return self._cluster

    async def __aexit__(self, *_: object) -> None:
        if self._cluster is not None:
            self._cluster.close()


class Cluster:
    """A cluster joined, by :func:`connect`.

    Calls share its connections, so a program needs one, used on the event loop
    it was joined on.
    """

    __slots__ = ("_inner",)

    def __init__(self, native: _native.Cluster) -> None:
        self._inner = native

    async def space(self, name: str | None = None) -> "Space":
        """The space named ``name``.

        Without ``name`` it is the one that the URL names, or else ``default``.
        """
        return Space(await self._inner.space(name))

    def close(self) -> None:
        """Leaves the cluster.

        Calls under way finish, and later ones fail as ``ClosedError``.
        """
        self._inner.close()


class Space(SpaceView):
    """Typed reads and writes of the maps in one space, and its graph.

    Giving up a call, as ``asyncio.timeout`` does, does not call it back: a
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
            await mine.gql("MATCH (p:Post) RETURN p.title AS title")  # theirs

            anyone = db.for_user(None)
            await anyone.gql("MATCH (p:Post) RETURN p.title AS title")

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

            async for user in db.live.get(users, "alice"):
                show(user)

        See :class:`Live`.
        """
        return LiveSpace(self._inner)

    @property
    def cached(self) -> CachedSpace:
        """Reads that are answered from copies in the program.

        They are for what is read often and seldom written::

            settings = await db.cached.get(tenants, tenant_id)

        The next that asks for the same takes microseconds. See
        :class:`CachedSpace`.
        """
        return CachedSpace(self._told, self._inner)

    async def get[K, V](self, map: Map[K, V], key: K) -> V | None:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none."""
        with self._told.call("get", map):
            return read_value(map, await self._inner.get(map.key(key)))

    async def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> list[V | None]:
        """The values ``keys`` of ``map`` hold, in their order.

        It takes one round trip to each shard they lie on, read at one version
        of it.
        """
        asked = b"".join([sized(map.key(key)) for key in keys])
        with self._told.call("get_many", map):
            read = Reader(await self._inner.get_many(asked))
        return [read_value(map, read.held()) for _ in keys]

    async def range[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> list[tuple[K, V]]:
        """The entries of ``map`` that ``options`` ask for, in key order.

        ::

            await db.range(scores, prefix=("alice",))
            await db.range(scores, ge=("alice", 1), lt=("alice", 10))
            await db.range(scores, prefix=("alice",), reverse=True, limit=10)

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
            read = Reader(await self._inner.range(asked))
        return [*entries(map, read)]

    async def scan[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> AsyncIterator[tuple[K, V]]:
        """The entries :meth:`range` reads, a page of about a megabyte at a time.

        ``async for key, value in db.scan(scores)`` reads each page as its
        entries are taken, at a version of its own, so a write meanwhile may
        show in a later page.
        """
        asked = encode_window(map, options)
        while asked is not None:
            with self._told.call("scan", map):
                page = Reader(await self._inner.page(asked))
            asked = page.held()
            for entry in entries(map, page):
                yield entry

    async def put[K, V](
        self,
        map: Map[K, V],
        key: K,
        value: V,
        *,
        expires_in: timedelta | None = None,
    ) -> None:
        """Sets ``key`` of ``map`` to ``value``, whatever it holds.

        ::

            await db.put(users, "alice", {"name": "Alice"})
            await db.put(sessions, id, user, expires_in=timedelta(minutes=30))

        Once a value expires, its key holds nothing. A later ``put`` without
        ``expires_in`` has it last.
        """
        batch = Batch().put(map, key, value, expires_in=expires_in)
        with self._told.call("put", map):
            await self._inner.write(bytes(batch))

    async def insert[K, V](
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
            await self._inner.write(bytes(batch))

    async def add[K](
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
            return Reader(await self._inner.write(bytes(batch))).one(LONG)

    async def delete[K, V](self, map: Map[K, V], key: K) -> None:
        """Deletes ``key`` of ``map``, if it holds anything."""
        with self._told.call("delete", map):
            await self._inner.write(bytes(Batch().delete(map, key)))

    async def write(self, batch: Batch) -> None:
        """Applies ``batch``, all of it or none.

        It takes one round trip when one shard holds its keys, and is one
        transaction across the shards otherwise.
        """
        with self._told.call("write", writes=len(batch)):
            await self._inner.write(bytes(batch))

    async def update[K, V](
        self,
        map: Map[K, V],
        key: K,
        change: Callable[[V | None], _Changed[V] | Awaitable[_Changed[V]]],
        *,
        expires_in: timedelta | None = None,
    ) -> V | None:
        """Gives ``key`` of ``map`` the value ``change`` makes of the one it holds.

        What the key holds in the end is returned::

            await db.update(scores, ("alice", 1), lambda held: (held or 0) * 2)

        ``change`` is given ``None`` for a key that holds nothing, and may
        return it to leave the key so. It returns :data:`DELETE` to delete the
        key: ``None`` for a key that holds a value is a ``return`` forgotten,
        and raises ``TypeError``.

        If another write to the key comes between, ``change`` is asked again
        about the new value, so it should depend on its input alone. It may be
        ``async``. An update takes two round trips, or one when the value stays
        as it is; :meth:`add` and :meth:`insert` do theirs in one.

        The new value lives as long as the one it replaces would have, or for
        ``expires_in`` from now on.
        """
        place = map.key(key)

        async def attempt() -> V | Outrun | None:
            look = await self._inner.look(place)
            held = look.held()
            before = read_value(map, held)
            changed = change(before)
            after = cast(
                "_Changed[V]", await changed if isawaitable(changed) else changed
            )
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
                await look.write(write)
            except ConflictError as why:
                return Outrun(why)
            return value

        with self._told.call("update", map):
            return await retried(attempt)

    async def transact[T](self, run: Callable[[Transaction], T | Awaitable[T]]) -> T:
        """What ``run`` returns, once all that it read and wrote is made as one.

        No other write comes between, and all of its writes are made, or none::

            async def pay(tx: oleaph.Transaction) -> None:
                source, target = await tx.get_many(accounts, ["alice", "bob"])
                if (source or 0) < 30:
                    raise ValueError("not enough")
                tx.put(accounts, "alice", (source or 0) - 30)
                tx.put(accounts, "bob", (target or 0) + 30)

            await db.transact(pay)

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
            return await retried(lambda: Attempt(self._inner, self._told).make(run))

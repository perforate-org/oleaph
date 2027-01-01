"""How a program joins a cluster, and the keys it does so by."""

from collections.abc import Generator, Iterable
from os import PathLike, fspath
from typing import Any, NamedTuple

from . import _native
from .client import Cluster

type Path = str | PathLike[str]


class GeneratedKey(NamedTuple):
    """What :func:`generate_key` returns."""

    key: str
    """What the client goes by: a secret, for ``connect(url, key=...)``."""
    public_key: str
    """What a node lets it in by, as ``--client``."""


def generate_key() -> GeneratedKey:
    """A new key for a client."""
    return GeneratedKey(*_native.new_key())


def public_key(*, key: str | None = None, key_dir: Path | None = None) -> str:
    """The public key that a node lets a client in by, as ``--client``.

    The client is the one that :func:`connect` joins as, given the same.
    """
    return _native.public_key(key, path(key_dir))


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
    key_dir: Path | None = None,
    charters: Iterable[Path] = (),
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
    return Connecting(url, key, path(key_dir), files, cache_bytes)


def path(path: Path | None) -> str | None:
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

    async def _join(self) -> Cluster:
        return Cluster(await _native.connect(*self._asked))

    def __await__(self) -> Generator[Any, Any, Cluster]:
        return self._join().__await__()

    async def __aenter__(self) -> Cluster:
        self._cluster = await self._join()
        return self._cluster

    async def __aexit__(self, *_: object) -> None:
        if self._cluster is not None:
            self._cluster.close()

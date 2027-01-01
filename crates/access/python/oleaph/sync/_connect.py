"""How a program without an event loop joins a cluster."""

from collections.abc import Iterable
from contextlib import AbstractContextManager
from os import fspath

from oleaph._connect import Path, path

from . import _native
from .client import Cluster


def connect(
    url: str | None = None,
    *,
    key: str | None = None,
    key_dir: Path | None = None,
    charters: Iterable[Path] = (),
    cache_bytes: int | None = None,
) -> Cluster:
    """Joins a cluster, which leaves it at the end of a ``with``.

    ::

        with oleaph.sync.connect("oleaph://...@127.0.0.1:7000", key=key) as cluster:
            db = cluster.space()

    What it takes is as :func:`oleaph.connect` has it.
    """
    files = [fspath(charter) for charter in charters]
    holding = (key, path(key_dir))
    return Cluster(_native.connect(url, holding, files, cache_bytes))


def timeout(seconds: float) -> AbstractContextManager[None]:
    """Has the calls within a ``with`` fail as ``TimeoutError`` after ``seconds``.

    ::

        with oleaph.sync.timeout(2):
            order = db.get(orders, id)

    That is for all of them together, and for the calls of this thread alone. A
    write that is given up so may still apply.
    """
    return _native.Timeout(seconds)

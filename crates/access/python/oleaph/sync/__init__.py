"""Oleaph DB's client for programs without an event loop.

It is that of :mod:`oleaph` without ``async`` and ``await``: each call returns its
answer, and other threads run while it waits::

    import oleaph
    import oleaph.sync

    users = oleaph.Map("users", oleaph.t.text, oleaph.t.text)

    with oleaph.sync.connect() as cluster:
        db = cluster.space()
        db.put(users, "alice", "Alice")

Maps, types, errors and keys are those of :mod:`oleaph`. The threads of a program
may share one cluster. Where there is an event loop, as in FastAPI, use
:func:`oleaph.connect`, since these calls would hold it up.
"""

from ._connect import connect, timeout
from .cached import CachedSpace
from .client import Cluster, Space
from .graph import Graph, GraphChanges, GraphReads, Snapshot, SpaceView, SubGraph
from .live import Live, LiveSpace, LiveView
from .stream import RowStream, StreamView
from .transaction import Transaction

__all__ = [
    "CachedSpace",
    "Cluster",
    "Graph",
    "GraphChanges",
    "GraphReads",
    "Live",
    "LiveSpace",
    "LiveView",
    "RowStream",
    "Snapshot",
    "Space",
    "SpaceView",
    "StreamView",
    "SubGraph",
    "Transaction",
    "connect",
    "timeout",
]

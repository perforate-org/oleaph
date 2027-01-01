"""Oleaph DB's client for Python: typed maps, a graph, and queries over it.

It reads and writes in as few round trips as each operation allows. See
:func:`connect`. For a program without ``async`` there is ``oleaph.sync``.
"""

from . import errors, nodes, t, temporal
from ._connect import (
    Connecting,
    GeneratedKey,
    connect,
    generate_key,
    principal_of,
    public_key,
)
from ._delete import DELETE
from ._json import Json
from .batch import Batch
from .cached import CachedSpace
from .client import Cluster, Space
from .errors import DecodeError, OleaphError
from .graph import (
    Direction,
    Graph,
    GraphChanges,
    GraphReads,
    Snapshot,
    SpaceView,
    Step,
    SubGraph,
)
from .live import Live, LiveSpace, LiveView
from .maps import Bounds, Map, RangeOptions
from .nodes import NodeId
from .query import Edge, Node, Path, QueryResult
from .stream import RowStream, StreamView
from .transaction import Transaction

__all__ = [
    "DELETE",
    "Batch",
    "Bounds",
    "CachedSpace",
    "Cluster",
    "Connecting",
    "DecodeError",
    "Direction",
    "Edge",
    "GeneratedKey",
    "Graph",
    "GraphChanges",
    "GraphReads",
    "Json",
    "Live",
    "LiveSpace",
    "LiveView",
    "Map",
    "Node",
    "NodeId",
    "OleaphError",
    "Path",
    "QueryResult",
    "RangeOptions",
    "RowStream",
    "Snapshot",
    "Space",
    "SpaceView",
    "Step",
    "StreamView",
    "SubGraph",
    "Transaction",
    "connect",
    "errors",
    "generate_key",
    "nodes",
    "principal_of",
    "public_key",
    "t",
    "temporal",
]

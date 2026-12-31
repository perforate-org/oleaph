"""Oleaph DB's client for Python: typed maps, a graph, and queries over it.

It reads and writes in as few round trips as each operation allows. See
:func:`connect`.
"""

from . import errors, nodes, t, temporal
from ._json import Json
from .batch import Batch
from .client import DELETE, Cluster, Space, client_key, connect
from .errors import DecodeError, OleaphError
from .graph import Direction, Graph, Snapshot, Step, SubGraph
from .maps import Bounds, Map, RangeOptions
from .nodes import NodeId
from .query import Edge, Node, Path, QueryResult

__all__ = [
    "DELETE",
    "Batch",
    "Bounds",
    "Cluster",
    "DecodeError",
    "Direction",
    "Edge",
    "Graph",
    "Json",
    "Map",
    "Node",
    "NodeId",
    "OleaphError",
    "Path",
    "QueryResult",
    "RangeOptions",
    "Snapshot",
    "Space",
    "Step",
    "SubGraph",
    "client_key",
    "connect",
    "errors",
    "nodes",
    "t",
    "temporal",
]

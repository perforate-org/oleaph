"""OleaphDB's client for Python: typed maps, a graph, and queries over it.

It reads and writes in as few round trips as each operation allows. See
:func:`connect`.
"""

from . import errors, fixed, nodes, t, temporal
from .batch import Batch
from .client import Cluster, Namespace, client_key, connect
from .errors import DecodeError, OleaphError
from .graph import Graph, Snapshot
from .labels import Direction, EdgeLabel, NodeLabel, Property, Step
from .maps import Bounds, Map, RangeOptions
from .nodes import NodeId
from .query import Edge, Node, Path, QueryResult

__all__ = [
    "Batch",
    "Bounds",
    "Cluster",
    "DecodeError",
    "Direction",
    "Edge",
    "EdgeLabel",
    "Graph",
    "Map",
    "Namespace",
    "Node",
    "NodeId",
    "NodeLabel",
    "OleaphError",
    "Path",
    "Property",
    "QueryResult",
    "RangeOptions",
    "Snapshot",
    "Step",
    "client_key",
    "connect",
    "errors",
    "fixed",
    "nodes",
    "t",
    "temporal",
]

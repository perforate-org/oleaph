"""OleaphDB's client for Python: typed maps, a graph, and queries over it.

It reads and writes in as few round trips as each operation allows. See
:func:`connect`.
"""

from . import chrono, errors, fixed, keys, nodes, values
from .batch import Batch, Guarded
from .client import Cluster, Namespace, client_key, connect
from .errors import OleaphError
from .graph import Graph, Snapshot
from .labels import Direction, EdgeLabel, NodeLabel, Property, Step
from .malformed import Malformed
from .maps import Bounds, Map
from .nodes import NodeId
from .query import Answer, Edge, Node, Path

__all__ = [
    "Answer",
    "Batch",
    "Bounds",
    "Cluster",
    "Direction",
    "Edge",
    "EdgeLabel",
    "Graph",
    "Guarded",
    "Malformed",
    "Map",
    "Namespace",
    "Node",
    "NodeId",
    "NodeLabel",
    "OleaphError",
    "Path",
    "Property",
    "Snapshot",
    "Step",
    "chrono",
    "client_key",
    "connect",
    "errors",
    "fixed",
    "keys",
    "nodes",
    "values",
]

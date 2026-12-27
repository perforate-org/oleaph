"""What names a node of a namespace's graph."""

from typing import NewType

NodeId = NewType("NodeId", int)
"""A node of a namespace's graph: the partition it lives in and its number there.

It never changes while the node lives. It is a plain integer, so nodes sort by
partition, then by number. As a key it is ``t.node_id``: what a program keeps
about its nodes is a map of them.
"""

_INDEX_BITS = 32
_INDICES = 1 << _INDEX_BITS
_PARTITIONS = 1 << 16


def at(partition: int, index: int) -> NodeId:
    """Node ``index`` of partition ``partition``."""
    if not (0 <= partition < _PARTITIONS and 0 <= index < _INDICES):
        raise ValueError(f"there is no node {partition}:{index}")
    return NodeId(partition << _INDEX_BITS | index)


def partition(node: NodeId) -> int:
    """The partition ``node`` lives in."""
    return node >> _INDEX_BITS


def index(node: NodeId) -> int:
    """The number of ``node`` in its partition."""
    return node % _INDICES

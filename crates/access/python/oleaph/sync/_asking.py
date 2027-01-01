# Made of ../_asking.py by scripts/sync.py: change that one.
"""Statements that ask a graph, and are told of."""

from collections.abc import Callable

from oleaph import _ask
from oleaph._told import Told


def ask(
    told: Told,
    query: Callable[[bytes], bytes | None],
    asked: bytes,
    within: bytes = b"",
) -> bytes | None:
    """What ``query`` answers ``asked`` of the part of a graph ``within`` says."""
    with told.call(_ask.operation(asked), asked=asked):
        return query(within + asked)

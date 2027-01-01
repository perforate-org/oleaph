"""Statements that ask a graph, and are told of."""

from collections.abc import Awaitable, Callable

from . import _ask
from ._told import Told


async def ask(
    told: Told,
    query: Callable[[bytes], Awaitable[bytes | None]],
    asked: bytes,
    within: bytes = b"",
) -> bytes | None:
    """What ``query`` answers ``asked`` of the part of a graph ``within`` says."""
    with told.call(_ask.operation(asked), asked=asked):
        return await query(within + asked)

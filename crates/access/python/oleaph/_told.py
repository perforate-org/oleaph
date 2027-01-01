"""Who is told of the calls of a space: nobody, unless ``_otel`` has somebody."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from . import _ask

if TYPE_CHECKING:
    from asyncio import Future
    from collections.abc import Awaitable, Callable
    from types import TracebackType

    from .maps import Map


class Telling:
    """What is told of one call, which began when this was made: here, nothing.

    The call is what is done with this as the context, or it ends with
    :meth:`settle`.
    """

    __slots__ = ()

    def __enter__(self) -> None:
        """The call is made in this context."""

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        at: TracebackType | None,
    ) -> None:
        """The call ended, with ``error`` if it failed."""

    def settle(self, call: Future[bytes | None]) -> None:
        """The call ended as ``call`` did."""


_NOTHING = Telling()


class Told:
    """Tells nobody of the calls that are made in a space."""

    __slots__ = ()

    def call(
        self,
        operation: str,
        map: Map[Any, Any] | None = None,
        *,
        asked: bytes | None = None,
        writes: int = 1,
    ) -> Telling:
        """Tells of a call that begins now.

        The program calls the method ``operation``, about ``map`` where it is
        about one. ``writes`` are applied together, and ``asked`` is what asks a
        graph.
        """
        del operation, map, asked, writes
        return _NOTHING

    async def ask(
        self,
        query: Callable[[bytes], Awaitable[bytes | None]],
        asked: bytes,
        within: bytes = b"",
    ) -> bytes | None:
        """What ``query`` answers ``asked`` of the part of a graph ``within`` says."""
        with self.call(_ask.operation(asked), asked=asked):
            return await query(within + asked)

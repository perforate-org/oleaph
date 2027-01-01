"""What a program without an event loop does in its own way, as ``../_await.py``."""

from collections.abc import Callable, Coroutine, Sequence
from time import sleep

from oleaph._frame import Reader
from oleaph._told import Told

from . import _native

type Held = list[bytes | None]

pause = sleep
"""Waits for some seconds."""


def settled[T](came: T) -> T:
    """What a function returned, which is no coroutine function."""
    if isinstance(came, Coroutine):
        came.close()
        raise TypeError(
            "the function is async: without an event loop give one that is not, "
            "or use oleaph.connect"
        )
    return came


class Gets:
    """The reads of keys in a transaction, each of which waits for its answer.

    ``begin`` is the transaction, and what it wrote since the last call.
    """

    __slots__ = ("_begin", "_told")

    def __init__(
        self, begin: Callable[[], tuple[_native.Transaction, bytes]], told: Told
    ) -> None:
        self._begin = begin
        self._told = told

    def of(self, places: Sequence[bytes]) -> Held:
        """What the keys ``places`` hold, each laid out after its length."""
        with self._told.call("get_many"):
            begun, writes = self._begin()
            read = Reader(begun.get_many(writes, b"".join(places)))
        return [read.held() for _ in places]

    def send(self) -> None:
        """Nothing: what was asked is answered."""

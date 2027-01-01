"""What a program with an event loop does in its own way.

``sync/_await.py`` is how one without does the same.
"""

import asyncio
from collections.abc import Awaitable, Callable, Sequence
from inspect import isawaitable
from typing import cast

from . import _native
from ._frame import Reader
from ._told import Told

type Held = list[bytes | None]

pause = asyncio.sleep
"""Waits for some seconds."""


async def settled[T](came: T | Awaitable[T]) -> T:
    """What a function that may be a coroutine function returned."""
    return cast("T", await came if isawaitable(came) else came)


class _Asked:
    """Keys to read in one call, and who waits for the values of which."""

    __slots__ = ("keys", "waiting")

    def __init__(self) -> None:
        self.keys: list[bytes] = []
        self.waiting: list[tuple[int, asyncio.Future[Held]]] = []

    def settle(self, answered: asyncio.Future[bytes | None]) -> None:
        """Gives each who waits what it asked for of what was ``answered``."""
        failed = answered.exception()
        read = None if failed else Reader(answered.result())
        for count, waiter in self.waiting:
            held = [] if read is None else [read.held() for _ in range(count)]
            if waiter.done():
                continue
            if failed is None:
                waiter.set_result(held)
            else:
                waiter.set_exception(failed)


class Gets:
    """The reads of keys in a transaction: those asked for together go as one.

    ``begin`` is the transaction, and what it wrote since the last call.
    """

    __slots__ = ("_asked", "_begin", "_told")

    def __init__(
        self, begin: Callable[[], tuple[_native.Transaction, bytes]], told: Told
    ) -> None:
        self._begin = begin
        self._told = told
        self._asked: _Asked | None = None

    async def of(self, places: Sequence[bytes]) -> Held:
        """What the keys ``places`` hold, each laid out after its length."""
        loop = asyncio.get_running_loop()
        if self._asked is None:
            self._asked = _Asked()
            loop.call_soon(self._send, self._asked)
        waiter: asyncio.Future[Held] = loop.create_future()
        self._asked.keys += places
        self._asked.waiting.append((len(places), waiter))
        return await waiter

    def send(self) -> None:
        """Asks for what was asked so far, before what is written next."""
        self._send(self._asked)

    def _send(self, asked: _Asked | None) -> None:
        if asked is None or asked is not self._asked:
            return
        self._asked = None
        telling = self._told.call("get_many")
        begun, writes = self._begin()
        came = begun.get_many(writes, b"".join(asked.keys))
        came.add_done_callback(asked.settle)
        came.add_done_callback(telling.settle)

"""A real node, run as a test's cluster and driven through its console."""

import asyncio
import os
import shutil
import socket
import subprocess
import tempfile
import time
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Self

import oleaph
from oleaph.client import Connecting

_BUILT = Path(__file__).parents[4] / "target/debug/oleaph"

OLEAPH = os.environ.get("OLEAPH_BIN", str(_BUILT))
"""The ``oleaph`` binary: ``cargo build -p oleaph-node`` makes the default."""


def _port() -> int:
    """A port nothing listens on, as far as the system knows."""
    with socket.create_server(("127.0.0.1", 0)) as server:
        return server.getsockname()[1]


def _key(*args: str) -> str:
    """What ``oleaph key`` prints, given ``args``."""
    asked = [OLEAPH, "key", *args]
    return subprocess.run(
        asked, check=True, capture_output=True, text=True, encoding="utf-8"
    ).stdout.strip()


class Node:
    """A cluster of one node.

    Its namespace ``ledger`` is Byzantine fault tolerant.
    """

    def __init__(self) -> None:
        self._dir = Path(tempfile.mkdtemp(prefix="oleaph-client-"))
        listen = f"127.0.0.1:{_port()}"
        home = self._dir / "node"
        transport = _key(str(home))
        self.client = self._dir / "client"
        self.charter = self._dir / "charter"
        self.peer = f"1={listen},{transport}"
        consensus = _key(str(home), "--consensus")
        member = f"member 1 {listen} {transport} {consensus} alice"
        self.charter.write_text(f"shard 40\nnamespace 7 ledger\n{member}\n", "utf-8")
        args = ["--id", "1", "--dir", str(home), "--listen", listen]
        args += ["--client", oleaph.client_key(self.client)]
        args += ["--bft", str(self.charter), "--found"]
        self._process = subprocess.Popen(
            [OLEAPH, "run", *args],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )
        self._hear("ready")
        # Written once its shard elected a leader.
        self.ask("put started yes", "ok at")

    def _hear(self, expected: str) -> None:
        assert self._process.stdout is not None
        said = self._process.stdout.readline()
        assert said.startswith(expected), said

    def ask(self, line: str, expected: str) -> None:
        """Types ``line`` at the console, whose one line of answer starts so."""
        assert self._process.stdin is not None
        self._process.stdin.write(f"{line}\n")
        self._hear(expected)

    def connect(self) -> Connecting:
        return oleaph.connect(
            key_dir=self.client, peers=[self.peer], charters=[self.charter]
        )

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *_: object) -> None:
        self._process.communicate("quit\n", timeout=30)
        shutil.rmtree(self._dir)


@asynccontextmanager
async def opened(node: Node, name: str = "default") -> AsyncGenerator[oleaph.Namespace]:
    """The namespace ``name`` of ``node``, to a client of its own."""
    async with node.connect() as cluster:
        yield await cluster.namespace(name)


async def until(holds: Callable[[], Awaitable[bool]]) -> None:
    """Asks every 20 ms whether ``holds``, for ten seconds at most."""
    end = time.monotonic() + 10
    while not await holds():
        assert time.monotonic() < end, "it did not come to hold"
        await asyncio.sleep(0.02)

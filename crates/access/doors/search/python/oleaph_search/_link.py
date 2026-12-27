"""How a server is reached."""

import http.client
import json
import threading
from http import HTTPStatus
from typing import Any, NamedTuple
from urllib.parse import quote, urlsplit


class SearchError(Exception):
    """Why the server did not do what was asked."""

    def __init__(self, status: int, detail: str) -> None:
        super().__init__(detail)
        self.status = status
        """The HTTP status: 404 where there is no such index, 401 without a key that holds."""


class Answer(NamedTuple):
    """What the server answered."""

    status: int
    body: Any


class Link:
    """A server, and a connection to it for each thread that asks."""

    def __init__(self, url: str, key: str | None, timeout: float) -> None:
        parts = urlsplit(url)
        if parts.scheme not in {"http", "https"} or parts.hostname is None:
            raise ValueError(
                f"a server's address is as http://127.0.0.1:7700, not {url}"
            )
        is_secret = parts.scheme == "https"
        self._kind = (
            http.client.HTTPSConnection if is_secret else http.client.HTTPConnection
        )
        self._at = (parts.hostname, parts.port)
        self._base = parts.path.rstrip("/")
        self._timeout = timeout
        self._headers = {} if key is None else {"Authorization": f"Bearer {key}"}
        self._mine = threading.local()

    def ask(self, method: str, *path: str, body: object = None) -> Answer:
        """What the server answers; raises `SearchError` where that is no success."""
        target = "/".join([self._base, *(quote(part, safe="") for part in path)])
        headers = dict(self._headers)
        said = None
        if body is not None:
            said = json.dumps(body, allow_nan=False).encode()
            headers["Content-Type"] = "application/json"
        status, answered = self._send(method, target, said, headers)
        if not HTTPStatus(status).is_success:
            raise SearchError(
                status, _detail(answered) or f"the server answered {status}"
            )
        return Answer(status, json.loads(answered) if answered else None)

    def _send(
        self, method: str, target: str, body: bytes | None, headers: dict[str, str]
    ) -> tuple[int, bytes]:
        kept: http.client.HTTPConnection | None = getattr(
            self._mine, "connection", None
        )
        if kept is not None:
            try:
                return self._over(kept, method, target, body, headers)
            except (
                http.client.RemoteDisconnected,
                BrokenPipeError,
                ConnectionResetError,
            ):
                # The server closed what nobody had asked over for long.
                pass
        host, port = self._at
        fresh = self._kind(host, port, timeout=self._timeout)
        return self._over(fresh, method, target, body, headers)

    def _over(
        self,
        connection: http.client.HTTPConnection,
        method: str,
        target: str,
        body: bytes | None,
        headers: dict[str, str],
    ) -> tuple[int, bytes]:
        # It is kept once it is known to be good for another request.
        self._mine.connection = None
        try:
            connection.request(method, target, body, headers)
            response = connection.getresponse()
            answered = response.read()
        except BaseException:
            connection.close()
            raise
        self._mine.connection = connection
        return response.status, answered


def _detail(answered: bytes) -> str | None:
    """The detail of the problem (RFC 9457) that was `answered`: a proxy answers otherwise."""
    try:
        return json.loads(answered)["detail"]
    except (ValueError, KeyError, TypeError):
        return None

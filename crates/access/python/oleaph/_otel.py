"""What the calls of a space tell OpenTelemetry of.

It is a span for each call, and how long it took. The API that this uses does
nothing until a program sets an SDK up.

What they say is what the conventions for database clients ask for:
https://opentelemetry.io/docs/specs/semconv/db/database-spans/.
"""

from __future__ import annotations

import time
from asyncio import CancelledError
from inspect import signature
from typing import TYPE_CHECKING, Any, override

from opentelemetry import context, metrics, trace

from . import _ask, _native
from ._told import Telling, Told
from .errors import OleaphError

if TYPE_CHECKING:
    from asyncio import Future
    from contextvars import Token
    from types import TracebackType

    from opentelemetry.context import Context

    from .maps import Map

_NAME = "oleaph"

_SECONDS = (0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10)
"""Where a call that is a round trip lies between, in seconds."""

_ADVICE = "explicit_bucket_boundaries_advisory"
if _ADVICE not in signature(metrics.Meter.create_histogram).parameters:
    raise ImportError("opentelemetry-api is older than 1.30")


class _Span(Telling):
    """The span of one call, and how long it took."""

    __slots__ = ("_about", "_began", "_durations", "_span", "_token")

    def __init__(
        self, span: trace.Span, about: dict[str, str], durations: metrics.Histogram
    ) -> None:
        self._span = span
        self._token: Token[Context] | None = None
        self._about = about
        self._durations = durations
        self._began = time.perf_counter()

    def _end(self, error: BaseException | None) -> None:
        took = time.perf_counter() - self._began
        if error is not None:
            # Its message may tell what the database holds, so it is not said.
            failed = _failure(error)
            self._about |= failed
            self._span.set_attributes(failed)
            self._span.set_status(trace.StatusCode.ERROR)
        self._durations.record(took, self._about)
        self._span.end()

    @override
    def __enter__(self) -> None:
        # Without an SDK there is none, and nothing to be a part of.
        if self._span.get_span_context().is_valid:
            self._token = context.attach(trace.set_span_in_context(self._span))

    @override
    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        at: TracebackType | None,
    ) -> None:
        if self._token is not None:
            context.detach(self._token)
        self._end(error)

    @override
    def settle(self, call: Future[bytes | None]) -> None:
        self._end(CancelledError() if call.cancelled() else call.exception())


class Traced(Told):
    """Tells of the calls that are made in the space named ``space``."""

    __slots__ = ("_durations", "_space", "_tracer")

    def __init__(self, space: str) -> None:
        self._space = space
        self._tracer = trace.get_tracer(_NAME)
        self._durations = metrics.get_meter(_NAME).create_histogram(
            "db.client.operation.duration",
            unit="s",
            description="Duration of database client operations.",
            explicit_bucket_boundaries_advisory=_SECONDS,
        )

    @override
    def call(
        self,
        operation: str,
        map: Map[Any, Any] | None = None,
        *,
        asked: bytes | None = None,
        writes: int = 1,
    ) -> _Span:
        about = {
            "db.system.name": "oleaph",
            "db.namespace": self._space,
            "db.operation.name": operation,
        }
        target = self._space
        if map is not None and map.name:
            about["db.collection.name"] = target = map.name
        span = self._tracer.start_span(
            f"{operation} {target}", kind=trace.SpanKind.CLIENT, attributes=about
        )
        if span.is_recording():
            query = None if asked is None else _ask.query(asked)
            if query is not None:
                span.set_attribute("db.query.text", _native.shape(operation, query))
            if writes != 1:
                span.set_attribute("db.operation.batch.size", writes)
        return _Span(span, about, self._durations)


def _failure(error: BaseException) -> dict[str, str]:
    """What failed, in as few words as tell one kind of failure from another."""
    if isinstance(error, OleaphError):
        return {"error.type": error.code, "db.response.status_code": error.code}
    return {"error.type": type(error).__qualname__}

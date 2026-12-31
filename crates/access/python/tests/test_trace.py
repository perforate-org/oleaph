from collections.abc import Iterator

import pytest
from opentelemetry import metrics, trace
from opentelemetry.sdk.metrics import MeterProvider
from opentelemetry.sdk.metrics.export import HistogramDataPoint, InMemoryMetricReader
from opentelemetry.sdk.trace import ReadableSpan, TracerProvider
from opentelemetry.sdk.trace.export import SimpleSpanProcessor
from opentelemetry.sdk.trace.export.in_memory_span_exporter import InMemorySpanExporter
from opentelemetry.trace import SpanKind, StatusCode

from oleaph import Batch, Map, Transaction, _trace, errors, t

from .node import Node, opened

colours = Map("traced-colours", t.text, t.text)
shades = Map("shades", t.text, t.i64)

_exporter = InMemorySpanExporter()
_reader = InMemoryMetricReader()


@pytest.fixture(scope="module", autouse=True)
def _sdk() -> None:
    provider = TracerProvider()
    provider.add_span_processor(SimpleSpanProcessor(_exporter))
    trace.set_tracer_provider(provider)
    metrics.set_meter_provider(MeterProvider([_reader]))


@pytest.fixture
def exporter() -> Iterator[InMemorySpanExporter]:
    _exporter.clear()
    yield _exporter
    _exporter.clear()


def said(span: ReadableSpan) -> dict[str, object]:
    """What ``span`` says, but for what all of them do."""
    assert span.kind is SpanKind.CLIENT
    about: dict[str, object] = dict(span.attributes or {})
    assert about.pop("db.system.name") == "oleaph"
    assert about.pop("db.namespace") == "default"
    assert span.name.startswith(f"{about.pop('db.operation.name')} ")
    return about


async def test_a_call_is_a_span(node: Node, exporter: InMemorySpanExporter) -> None:
    async with opened(node) as db:
        await db.put(colours, "sky", "blue")
        await db.get(colours, "sky")
        await db.write(Batch().put(colours, "sea", "green").put(colours, "sun", "red"))
        await db.gql("MATCH (c:Colour) WHERE c.name = 'secret' RETURN c.name LIMIT 3")
        await db.graph.get_node(await db.graph.add_node(["Colour"]))
    spans = exporter.get_finished_spans()
    collection = {"db.collection.name": "traced-colours"}
    assert [(span.name, said(span)) for span in spans] == [
        ("put traced-colours", collection),
        ("get traced-colours", collection),
        ("write default", {"db.operation.batch.size": 2}),
        (
            "gql default",
            {
                "db.query.text": "MATCH (c:Colour) WHERE c.name = ? "
                "RETURN c.name LIMIT ?"
            },
        ),
        ("add_node default", {}),
        ("get_nodes default", {}),
    ]


async def test_a_failure_tells_its_code_alone(
    node: Node, exporter: InMemorySpanExporter
) -> None:
    async with opened(node) as db:
        await db.put(colours, "night", "black")
        exporter.clear()
        with pytest.raises(errors.AlreadyExistsError):
            await db.insert(colours, "night", "blue")
    (span,) = exporter.get_finished_spans()
    code = "already-exists"
    assert span.status.status_code is StatusCode.ERROR
    assert span.status.description is None
    assert span.events == ()
    assert said(span) == {
        "db.collection.name": "traced-colours",
        "db.response.status_code": code,
        "error.type": code,
    }


async def test_a_transaction_is_a_span_with_its_calls_inside(
    node: Node, exporter: InMemorySpanExporter
) -> None:
    async def darken(tx: Transaction) -> None:
        tx.put(shades, "grey", (await tx.get(shades, "grey") or 0) + 1)
        await tx.range(shades)

    async with opened(node) as db:
        await db.transact(darken)
    *inside, whole = exporter.get_finished_spans()
    assert whole.name == "transact default"
    assert whole.parent is None
    names = [span.name for span in inside]
    assert names == ["get_many default", "range shades", "commit default"]
    context = whole.get_span_context()
    assert context is not None
    parents = {span.parent.span_id for span in inside if span.parent is not None}
    assert parents == {context.span_id}


async def test_how_long_calls_took_is_counted(node: Node) -> None:
    async with opened(node) as db:
        await db.delete(shades, "white")
        await db.delete(shades, "black")
    read = _reader.get_metrics_data()
    assert read is not None
    (metric,) = (
        metric
        for resource in read.resource_metrics
        for scope in resource.scope_metrics
        for metric in scope.metrics
        if metric.name == "db.client.operation.duration"
    )
    assert metric.unit == "s"
    (point,) = (
        point
        for point in metric.data.data_points
        if (point.attributes or {}).get("db.operation.name") == "delete"
        and (point.attributes or {}).get("db.collection.name") == "shades"
    )
    assert isinstance(point, HistogramDataPoint)
    assert point.count == 2
    assert 0 < point.sum < 60
    assert point.explicit_bounds[0] == 0.001


async def test_nothing_is_told_where_there_is_no_api(
    node: Node, exporter: InMemorySpanExporter, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(_trace, "Traced", None)
    async with opened(node) as db:
        await db.put(colours, "snow", "white")
        assert await db.transact(lambda tx: tx.get(colours, "snow")) == "white"
        assert (await db.gql("RETURN 1 AS one")).rows == [{"one": 1}]
    assert exporter.get_finished_spans() == ()

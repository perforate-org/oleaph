import datetime as dt
import math
from dataclasses import dataclass
from decimal import Decimal
from typing import Any

import pytest

from oleaph import (
    Answer,
    Edge,
    EdgeLabel,
    NodeId,
    NodeLabel,
    Path,
    chrono,
    errors,
)
from oleaph import Node as GraphNode
from oleaph._frame import Reader
from oleaph._value import Parameter
from oleaph.query import decode_answer, encode_gql, encode_sql

from .node import Node, opened

PERSON = NodeLabel(0)
FOLLOWS = EdgeLabel(0)

GIVEN: dict[str, Parameter] = {
    "nothing": None,
    "yes": True,
    "text": "héllo",
    "bytes": b"\x00\xff",
    "half": 0.5,
    "whole": 2.0,
    "least": -(1 << 63),
    "unsigned": (1 << 64) - 1,
    "wide": -(1 << 127),
    "widest": (1 << 128) - 1,
    "signed256": -(1 << 255),
    "unsigned256": (1 << 256) - 1,
    "price": Decimal("-12.50"),
    "longest": Decimal((1 << 96) - 1).scaleb(-28),
    "list": [1, "two", [False]],
    "record": {"a": 1, "b": {"c": None}},
    "date": chrono.Date(-1),
    "time": chrono.Time(1),
    "local_time": chrono.LocalTime(86_399_999_999_999),
    "datetime": chrono.DateTime(-5, 999_999_999),
    "local_datetime": chrono.LocalDateTime(5, 1),
    "zoned_datetime": chrono.ZonedDateTime(5, 1, -3600),
    "zoned_time": chrono.ZonedTime(5, 3600),
    "duration": chrono.Duration(-1, -5),
}


async def test_a_parameter_comes_back_as_the_value_it_was(node: Node) -> None:
    longest = Decimal((0, (*map(int, str((1 << 96) - 1)),), -28))
    given = {**GIVEN, "longest": longest}
    asked = ", ".join(f"${name} AS {name}_" for name in given)
    async with opened(node) as db:
        answer = await db.gql(f"RETURN {asked}", **given)
    assert answer.columns == tuple(f"{name}_" for name in given)
    (row,) = answer.rows
    for name, held, value in zip(given, row, given.values(), strict=True):
        assert (type(held), held) == (type(value), value), name
    assert str(row[list(given).index("price")]) == "-12.50"


@dataclass
class Moments:
    date: dt.date
    naive: dt.datetime
    zoned: dt.datetime
    time: dt.time
    zoned_time: dt.time
    delta: dt.timedelta


async def test_pythons_own_dates_and_times_come_back_as_they_were(node: Node) -> None:
    zone = dt.timezone(dt.timedelta(hours=9))
    moments = Moments(
        date=dt.date(1969, 12, 31),
        naive=dt.datetime(1960, 2, 29, 1, 2, 3, 4),
        zoned=dt.datetime(2026, 12, 24, 3, tzinfo=zone),
        time=dt.time(23, 59, 59, 999_999),
        zoned_time=dt.time(1, 2, tzinfo=zone),
        delta=dt.timedelta(days=-1, microseconds=5),
    )
    asked = ", ".join(f"${name} AS `{name}`" for name in vars(moments))
    async with opened(node) as db:
        answer = await db.gql(f"RETURN {asked}", **vars(moments))
        moment = await db.gql("RETURN $t AS t", t=chrono.DateTime(-1, 999_999_999))
    assert answer.into(Moments) == [moments]
    (then,) = moment.into(At)
    assert then.t == dt.datetime(1969, 12, 31, 23, 59, 59, 999_999, tzinfo=dt.UTC)
    assert answer.into(Moments)[0].zoned.utcoffset() == dt.timedelta(hours=9)
    utc = chrono.Time(5000).to_python()
    assert utc == dt.time(microsecond=5, tzinfo=dt.UTC)


@dataclass
class At:
    t: dt.datetime


async def test_what_no_query_takes_is_not_sent(node: Node) -> None:
    refused: list[tuple[Any, type[Exception]]] = [
        (1 << 256, OverflowError),
        (object(), TypeError),
        (Decimal("NaN"), ValueError),
        (Decimal("1e-29"), OverflowError),
        (Decimal(1 << 96), OverflowError),
        (chrono.Date(1 << 31), OverflowError),
    ]
    async with opened(node) as db:
        for value, error in refused:
            with pytest.raises(error):
                await db.gql("RETURN $n", n=value)
        answer = await db.gql("RETURN $n / 2 AS half, $e AS e", n=5, e=Decimal("1e3"))
    assert answer.rows == [(Decimal("2.5"), Decimal(1000))]


def test_a_query_lies_as_its_language_and_text_then_its_parameters() -> None:
    assert encode_gql("", {}) == bytes([1, 0, 0, 0, 0, 30, 0, 0, 0, 0])
    assert encode_sql("", ()) == bytes([2, 0, 0, 0, 0, 28, 0, 0, 0, 0])


async def test_the_graph_is_asked_in_sql_as_well(node: Node) -> None:
    async with opened(node) as db:
        made = "INSERT INTO pets (name, age) VALUES ($1, $2), ('Tom', 3)"
        await db.sql(made, "Rex", 5)
        answer = await db.sql("SELECT name FROM pets WHERE age > $1", 4)
        assert answer.rows == [("Rex",)]
        assert (await db.gql("MATCH (p:pets) RETURN count(*) AS n")).rows == [(2,)]
        with pytest.raises(errors.Invalid):
            await db.sql("SELECT")


def test_narrow_numbers_are_read_by_their_width() -> None:
    def read(*values: int) -> list[Any]:
        column = [1, 0, 0, 0, 1, 0, 0, 0, 97]
        rows = values[0]
        answer = decode_answer(Reader(bytes([*column, rows, 0, 0, 0, *values[1:]])))
        return [value for (value,) in answer.rows]

    integers = [2, 255, 3, 254, 255, 4, 253, 255, 255, 255, 8, 255, 9, 254, 255]
    others = [10, 253, 255, 255, 255, 15, 0, 0, 0, 63]
    assert read(7, *integers, *others) == [-1, -2, -3, 255, 65_534, 4_294_967_293, 0.5]
    halves = read(3, 14, 0, 193, 14, 0, 252, 14, 1, 124)
    assert halves[:2] == [-2.5, -math.inf]
    assert math.isnan(halves[2])
    with pytest.raises(errors.Failed):
        read(1, 99)


@dataclass
class Followed:
    a: GraphNode
    e: Edge
    id: NodeId


@dataclass
class Walk:
    q: Path


@dataclass
class Count:
    n: int


@pytest.mark.parametrize("name", ["default", "ledger"])
async def test_a_query_sees_nodes_edges_and_paths_by_their_names(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:
        graph = db.graph()
        person = NodeLabel(20)
        knows = EdgeLabel(20)
        alice = await graph.add_node(labels=[person])
        bob = await graph.add_node(labels=[person], near=[alice])
        await graph.add_edge(alice, bob, knows)
        await graph.name_label(person, "Person")
        await graph.name_label(person, "Person")
        await graph.name_label(knows, "KNOWS")
        answer = await db.gql(
            """
            MATCH (a:Person)-[e:KNOWS]->(b) WHERE element_id(a) = $id
            RETURN a, e, element_id(b) AS id
            """,
            id=alice,
        )
        a, b = (GraphNode(id, ["Person"], {}) for id in (alice, bob))
        e = Edge("KNOWS", from_=alice, to=bob)
        assert answer.into(Followed) == [Followed(a, e, bob)]
        walks = await db.gql("MATCH q = (:Person)-[:KNOWS]->{1,3}(b) RETURN q")
        assert walks.into(Walk) == [Walk(Path([a, b], [e]))]
        count = await db.gql("MATCH (:Person)-[:KNOWS]->(b) RETURN count(b) AS n")
        assert count.into(Count) == [Count(1)]


@dataclass
class Made:
    r: GraphNode


@pytest.mark.parametrize("name", ["default", "ledger"])
async def test_a_query_changes_the_graph_all_of_it_or_not_at_all(
    node: Node, name: str
) -> None:
    async with opened(node, name) as db:

        async def names() -> list[Any]:
            found = await db.gql("MATCH (r:Robot) RETURN r.name AS name ORDER BY name")
            return [name for (name,) in found.rows]

        made = await db.gql(
            "INSERT (r:Robot {name: $name})-[:MADE]->(:Robot {name: 'R2'}) RETURN r",
            name="R1",
        )
        (row,) = made.into(Made)
        assert (row.r.labels, row.r.properties) == (["Robot"], {"name": "R1"})
        await db.gql(
            "MATCH (r:Robot) WHERE element_id(r) = $id SET r.name = 'R3'", id=row.r.id
        )
        assert await names() == ["R2", "R3"]
        with pytest.raises(errors.Faulted):
            await db.gql("MATCH (r:Robot) SET r.name = 1 / 0")
        assert await names() == ["R2", "R3"]
        await db.gql("MATCH (r:Robot) DETACH DELETE r")
        assert await names() == []


async def test_a_label_has_one_name_and_a_name_one_label(node: Node) -> None:
    async with opened(node) as db:
        graph = db.graph()
        await graph.name_label(NodeLabel(7), "City")
        with pytest.raises(errors.Taken):
            await graph.name_label(NodeLabel(7), "Town")
        with pytest.raises(errors.Taken):
            await graph.name_label(NodeLabel(8), "City")
        await graph.name_label(EdgeLabel(8), "City")
        with pytest.raises(errors.Invalid):
            await graph.name_label(NodeLabel(9), "")
        with pytest.raises(errors.Invalid):
            await graph.name_label(NodeLabel(40_000), "Far")


async def test_a_query_that_cannot_be_answered_says_why(node: Node) -> None:
    async with opened(node) as db:
        for query in ("MATCH", "RETURN $missing"):
            with pytest.raises(errors.Invalid):
                await db.gql(query)
        with pytest.raises(errors.Faulted):
            await db.gql("FOR x IN 1 RETURN x")


@dataclass
class Inner:
    a: str
    c: float


@dataclass
class Everything:
    one: int
    words: Any
    nothing: str | None
    many: list[float]
    r: Inner
    also: int | str


def test_an_answer_is_read_as_the_dataclass_it_is_given() -> None:
    columns = ("one", "words", "nothing", "many", "r", "also")
    row: tuple[Any, ...] = (
        1,
        "a",
        None,
        [1, Decimal("0.5")],
        {"a": "b", "c": 1, "d": 0},
        "x",
    )
    read = Answer(columns, [row]).into(Everything)
    assert read == [Everything(1, "a", None, [1.0, 0.5], Inner("b", 1.0), "x")]


@pytest.mark.parametrize(
    ("kind", "value"),
    [
        (int, True),
        (int, 1.0),
        (int, Decimal(1)),
        (float, "1"),
        (float, True),
        (float, (1 << 53) + 1),
        (float, 1 << 2000),
        (str, 1),
        (bool, 1),
        (bytes, "a"),
        (Decimal, 1),
        (list[int], ["a"]),
        (list[int], "a"),
        (dict[str, int], {"a": "b"}),
        (int | None, "a"),
        (Inner, {"a": "b"}),
        (Inner, 1),
        (dt.date, chrono.DateTime(0, 0)),
        (dt.datetime, chrono.Date(0)),
        (dt.date, chrono.Date((1 << 31) - 1)),
        (dt.timedelta, chrono.Duration(1, 0)),
        (dt.date, "2026-12-24"),
        (chrono.Date, chrono.Time(0)),
    ],
)
def test_a_value_of_another_type_is_mistyped(kind: Any, value: Any) -> None:
    row = type("Row", (), {"__annotations__": {"field": kind}})
    with pytest.raises(errors.Mistyped, match="field: "):
        Answer(("field",), [(value,)]).into(dataclass(row))


def test_what_no_value_can_be_read_as_is_refused() -> None:
    answer = Answer(("a",), [(1,)])
    with pytest.raises(TypeError, match="is no dataclass"):
        answer.into(int)
    for kind in (set[int], dict[int, int], complex):
        row = type("Row", (), {"__annotations__": {"a": kind}})
        with pytest.raises(TypeError):
            answer.into(dataclass(row))
    with pytest.raises(errors.Mistyped, match="there is no n"):
        answer.into(Count)

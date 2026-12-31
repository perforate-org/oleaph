import datetime as dt
import json
import math
from dataclasses import dataclass
from decimal import Decimal
from ipaddress import ip_address, ip_interface, ip_network
from typing import Any
from uuid import UUID

import pytest

from oleaph import (
    DecodeError,
    Edge,
    Json,
    NodeId,
    Path,
    QueryResult,
    _ask,  # pyright: ignore[reportPrivateUsage]
    errors,
    temporal,
)
from oleaph import Node as GraphNode
from oleaph._frame import Reader
from oleaph._value import QueryParameter, decode_value, encode_value
from oleaph.query import decode_result

from .node import Node, opened

GIVEN: dict[str, QueryParameter] = {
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
    "price": Decimal("-12.5"),
    "id": UUID("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
    "address": ip_interface("10.1.2.3/8"),
    "long_address": ip_interface("2001:db8::1"),
    "network": ip_network("10.0.0.0/8"),
    "long_network": ip_network("::/0"),
    "longest": Decimal("0." + "9" * 38),
    "list": [1, "two", [False]],
    "record": {"a": 1, "b": {"c": None}},
    "date": temporal.Date(-1),
    "time": temporal.Time(1),
    "local_time": temporal.LocalTime(86_399_999_999_999),
    "datetime": temporal.DateTime(-5, 999_999_999),
    "local_datetime": temporal.LocalDateTime(5, 1),
    "zoned_datetime": temporal.ZonedDateTime(5, 1, -3600),
    "far_datetime": temporal.DateTime(253_402_300_799, 999_999_999),
    "far_local_datetime": temporal.LocalDateTime(-(1 << 40), 1),
    "far_zoned_datetime": temporal.ZonedDateTime(1 << 40, 1, 3600),
    "zoned_time": temporal.ZonedTime(5, 3600),
    "duration": temporal.Duration(-1, -5),
}


def test_an_address_lies_as_the_server_keeps_it() -> None:
    assert encode_value(ip_interface("10.1.2.3/8")) == bytes((40, 8, 4, 10, 1, 2, 3))
    assert encode_value(ip_address("10.1.2.3")) == bytes((40, 32, 4, 10, 1, 2, 3))
    assert encode_value(ip_network("::/0")) == bytes((41, 0, 6)) + bytes(16)
    with pytest.raises(ValueError, match="of one machine"):
        encode_value(ip_address("fe80::1%eth0"))


def laid(value: object) -> bytes:
    """How ``value`` lies as a document, which is read back as it was."""
    data = encode_value(Json(value))
    read = Reader(data)
    assert decode_value(read) == json.loads(json.dumps(value))
    assert data[0] == 39
    return data[5:]


def test_a_json_document_lies_as_the_server_keeps_it() -> None:
    assert laid(None) == b"\x00"
    assert laid([True, False, "h\u00e9"]) == b"\x66\x02\x01\x35h\xc3\xa9"
    assert laid(0) == laid(-0.0) == b"\x03"
    assert laid(1.0) == b"\x13\x01"
    for size, whole in [(1, 127), (1, -128), (2, 128), (2, -129), (8, -(1 << 63))]:
        lies = whole.to_bytes(size, "little", signed=True)
        assert laid(whole) == bytes((size << 4 | 3,)) + lies
    for spelt, number in {
        "0.5": 0.5,
        "-12.25": -12.25,
        "0.000001": 1e-6,
        "1e-7": 1e-7,
        "-1.5e-7": -1.5e-7,
        "9223372036854775808": 1 << 63,
        "100000000000000000000": 1e20,
        "1e+21": 1e21,
        "1.25e+30": 1.25e30,
        "123456789012345678901": 123456789012345678901,
        "1.234567890123456789012e+21": 1234567890123456789012,
    }.items():
        data = encode_value(Json(number))[5:]
        assert data[0] & 0xF == 4
        assert data.endswith(spelt.encode())
        assert len(data) == len(spelt) + (1 if len(spelt) <= 11 else 2)
        assert decode_value(Reader(encode_value(Json(number)))) == number


def test_a_json_number_past_every_float_is_infinite() -> None:
    text = b"1e+999999999"
    data = bytes((39, len(text) + 2, 0, 0, 0, 0xC4, len(text))) + text
    assert decode_value(Reader(data)) == math.inf


def test_the_fields_of_a_json_document_lie_in_one_order() -> None:
    # The shorter name first, then by the bytes of their UTF-8.
    lies = b"\xc7\x11\x15a\x13\x03\x15b\x13\x02\x25ab\x00\x25bb\x13\x01"
    assert laid({"bb": 1, "b": 2, "a": 3, "ab": None}) == lies
    assert Json({"a": 1, "b": 2}) == Json({"b": 2.0, "a": 1})
    assert len({Json([1]), Json((1,)), Json([2])}) == 2
    assert Json([1]) != [1]
    assert repr(Json((1,))) == "Json([1])"


def test_a_long_json_value_lies_after_how_long_it_is() -> None:
    for head in (
        b"\xb5",
        b"\xc5\x0c",
        b"\xc5\xff",
        b"\xd5\x00\x01",
        b"\xe5\x00\x00\x01\x00",
    ):
        length = int.from_bytes(head[1:], "little") or 11
        assert laid("x" * length) == head + b"x" * length


def test_what_is_no_json_document_fails() -> None:
    for value in (math.nan, math.inf):
        with pytest.raises(ValueError, match="JSON compliant"):
            Json(value)
    with pytest.raises(TypeError):
        Json(object())
    for held in (b"", b"\x08", b"\x15", b"\xc5", b"\xd5\x01"):
        with pytest.raises(DecodeError):
            decode_value(Reader(bytes((39, len(held), 0, 0, 0)) + held))


async def test_a_parameter_comes_back_as_the_value_it_was(node: Node) -> None:
    given = {**GIVEN, "zeros": Decimal("0.00"), "padded": Decimal("-2.50")}
    asked = ", ".join(f"${name} AS {name}_" for name in given)
    async with opened(node) as db:
        result = await db.gql(f"RETURN {asked}", **given)
    assert result.columns == tuple(f"{name}_" for name in given)
    (row,) = result.rows
    for name, held, value in zip(given, row.values(), given.values(), strict=True):
        assert (type(held), held) == (type(value), value), name
    assert [str(row[name]) for name in ("price_", "zeros_", "padded_")] == [
        "-12.5",
        "0",
        "-2.5",
    ]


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
        result = await db.gql(f"RETURN {asked}", **vars(moments))
        moment = await db.gql("RETURN $t AS t", t=temporal.DateTime(-1, 999_999_999))
    assert result.into(Moments) == [moments]
    (then,) = moment.into(At)
    assert then.t == dt.datetime(1969, 12, 31, 23, 59, 59, 999_999, tzinfo=dt.UTC)
    assert result.into(Moments)[0].zoned.utcoffset() == dt.timedelta(hours=9)
    utc = temporal.Time(5000).to_python()
    assert utc == dt.time(microsecond=5, tzinfo=dt.UTC)


@pytest.mark.parametrize(
    ("seconds", "nanos", "size"),
    [
        (0, 0, 8),
        (-1, 999_999_999, 8),
        (9_223_372_036, 854_775_807, 8),
        (9_223_372_036, 854_775_808, 12),
        (-9_223_372_037, 145_224_192, 8),
        (-9_223_372_037, 145_224_191, 12),
    ],
)
def test_a_datetime_is_laid_in_8_bytes_or_in_12_where_they_do_not_reach_it(
    seconds: int, nanos: int, size: int
) -> None:
    for value, near, far, zone in [
        (temporal.DateTime(seconds, nanos), 35, 23, 0),
        (temporal.LocalDateTime(seconds, nanos), 36, 24, 0),
        (temporal.ZonedDateTime(seconds, nanos, -3600), 37, 25, 4),
    ]:
        laid = encode_value(value)
        assert (laid[0], len(laid)) == (near if size == 8 else far, 1 + size + zone)
        assert decode_value(Reader(laid)) == value


def test_a_whole_second_of_nanoseconds_is_no_datetime_s() -> None:
    with pytest.raises(OverflowError):
        encode_value(temporal.DateTime(0, 1_000_000_000))


@dataclass
class At:
    t: dt.datetime


@pytest.mark.parametrize(
    ("text", "value"),
    [
        ("1969-12-31", temporal.Date(-1)),
        ("2024-02-29", temporal.Date(19_782)),
        ("0000-03-01", temporal.Date(-719_468)),
        ("-000001-12-31", temporal.Date(-719_529)),
        ("+010000-01-01", temporal.Date(2_932_897)),
        ("+5881580-07-11", temporal.Date((1 << 31) - 1)),
        ("00:00:00.000000001Z", temporal.Time(1)),
        ("23:59:59.9", temporal.LocalTime(86_399_900_000_000)),
        ("01:02:03-03:30", temporal.ZonedTime(3_723_000_000_000, -12_600)),
        ("1969-12-31T23:59:59.5Z", temporal.DateTime(-1, 500_000_000)),
        ("2026-12-24T09:30:00", temporal.LocalDateTime(1_798_104_600, 0)),
        (
            "2026-12-24T18:30:00+09:00",
            temporal.ZonedDateTime(1_798_104_600, 0, 32_400),
        ),
        ("1970-01-01T00:00:01+00:00:01", temporal.ZonedDateTime(0, 0, 1)),
        ("PT0S", temporal.Duration(0, 0)),
        ("P14M", temporal.Duration(14, 0)),
        ("-P1MT1.5S", temporal.Duration(-1, -1_500_000_000)),
        ("P1MT-0.5S", temporal.Duration(1, -500_000_000)),
    ],
)
def test_a_time_is_written_as_iso_8601_has_it(
    text: str, value: temporal.Temporal
) -> None:
    assert str(value) == text


async def test_what_no_query_takes_is_not_sent(node: Node) -> None:
    refused: list[tuple[Any, type[Exception]]] = [
        (1 << 256, OverflowError),
        (object(), TypeError),
        (Decimal("NaN"), ValueError),
        (Decimal("1e-39"), OverflowError),
        (Decimal("1e38"), OverflowError),
        (temporal.Date(1 << 31), OverflowError),
    ]
    async with opened(node) as db:
        for value, error in refused:
            with pytest.raises(error):
                await db.gql("RETURN $n", n=value)
        result = await db.gql("RETURN $n / 2 AS half, $e AS e", n=5, e=Decimal("1e3"))
    assert result.rows == [{"half": Decimal("2.5"), "e": Decimal(1000)}]


def test_a_query_lies_as_its_text_then_a_record_of_its_parameters() -> None:
    assert _ask.gql("", {}) == bytes([0, 0, 0, 0, 0, 30, 0, 0, 0, 0])
    assert _ask.sql("", ()) == bytes([14, 0, 0, 0, 0, 28, 0, 0, 0, 0])


async def test_the_graph_is_asked_in_sql_as_well(node: Node) -> None:
    async with opened(node) as db:
        made = "INSERT INTO pets (name, age) VALUES ($1, $2), ('Tom', 3)"
        await db.sql(made, "Rex", 5)
        older = "SELECT name FROM pets WHERE age > $1"
        assert (await db.sql(older, 4)).rows == [{"name": "Rex"}]
        assert (await db.graph.snapshot().sql(older, 9)).rows == []
        assert (await db.gql("MATCH (p:pets) RETURN count(*) AS n")).rows == [{"n": 2}]
        with pytest.raises(errors.InvalidArgumentError):
            await db.sql("SELECT")


async def test_a_query_that_does_not_read_says_where(node: Node) -> None:
    async with opened(node) as db:
        place = "'RETRUN' at line 2, column 1$"
        with pytest.raises(errors.InvalidArgumentError, match=place):
            await db.gql("MATCH (p:Person)\nRETRUN p.name")


async def test_a_table_refuses_what_it_does_not_hold(node: Node) -> None:
    async with opened(node) as db:
        await db.sql("CREATE TABLE owners (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
        add = "INSERT INTO owners (id, name) VALUES ($1, $2)"
        await db.sql(add, 1, "Ann")
        with pytest.raises(errors.AlreadyExistsError):
            await db.sql(add, 1, "Bob")
        with pytest.raises(errors.ConstraintViolationError):
            await db.sql(add, 2, None)
        with pytest.raises(errors.TypeMismatchError):
            await db.sql(add, "two", "Bob")
        rows = (await db.sql("SELECT * FROM owners")).rows
        assert rows == [{"id": 1, "name": "Ann"}]


async def test_a_column_of_json_keeps_documents(node: Node) -> None:
    async with opened(node) as db:
        await db.sql("CREATE TABLE notes (id INTEGER PRIMARY KEY, body JSONB)")
        add = "INSERT INTO notes (id, body) VALUES ($1, $2)"
        body = {"tags": ["a", None], "at": {"x": 0.1, "far": 1e300, "all": 1 << 70}}
        documents = [body, Json(body), Json("a"), '{"n": 1}', Json(None)]
        for number, document in enumerate(documents):
            await db.sql(add, number, document)
        rows = (await db.sql("SELECT body FROM notes ORDER BY id")).rows
        assert [row["body"] for row in rows] == [body, body, "a", {"n": 1}, None]
        found = "SELECT id FROM notes WHERE body @> $1 ORDER BY id"
        same = (await db.sql(found, Json({"at": {"x": 0.1}}))).rows
        assert same == [{"id": 0}, {"id": 1}]


def test_narrow_numbers_are_read_by_their_width() -> None:
    def read(*values: int) -> list[Any]:
        column = [1, 0, 0, 0, 1, 0, 0, 0, 97, 0]
        rows = values[0]
        result = decode_result(Reader(bytes([*column, rows, 0, 0, 0, *values[1:]])))
        return [row["a"] for row in result.rows]

    integers = [2, 255, 3, 254, 255, 4, 253, 255, 255, 255, 8, 255, 9, 254, 255]
    others = [10, 253, 255, 255, 255, 15, 0, 0, 0, 63]
    assert read(7, *integers, *others) == [-1, -2, -3, 255, 65_534, 4_294_967_293, 0.5]
    halves = read(3, 14, 0, 193, 14, 0, 252, 14, 1, 124)
    assert halves[:2] == [-2.5, -math.inf]
    assert math.isnan(halves[2])
    with pytest.raises(DecodeError):
        read(1, 99)


@pytest.mark.parametrize("name", ["default", "ledger"])
async def test_a_decimal_shows_the_digits_its_column_is_declared_with(
    node: Node, name: str
) -> None:
    longest = Decimal("9" * 36 + ".5")
    async with opened(node, name) as db:
        await db.sql("CREATE TABLE prices (id INTEGER, price DECIMAL(38, 2))")
        add = "INSERT INTO prices (id, price) VALUES ($1, $2)"
        await db.sql(add, 1, Decimal("2.5"))
        await db.sql(add, 2, Decimal(-3))
        await db.sql(add, 3, longest)
        await db.sql(add, 4, None)
        rows = (await db.sql("SELECT price FROM prices ORDER BY id")).rows
        doubled = await db.gql("MATCH (p:prices {id: 1}) RETURN p.price * 2 AS twice")
    shown = [str(row["price"]) for row in rows]
    assert shown == ["2.50", "-3.00", f"{longest}0", "None"]
    assert str(doubled.rows[0]["twice"]) == "5.00"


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
        graph = db.graph
        alice = await graph.add_node(["Person"])
        bob = await graph.add_node(["Person"], near=[alice])
        await graph.add_edge(alice, bob, "KNOWS", {"since": 2020})
        result = await db.gql(
            """
            MATCH (a:Person)-[e:KNOWS]->(b) WHERE element_id(a) = $id
            RETURN a, e, element_id(b) AS id
            """,
            id=alice,
        )
        a, b = (GraphNode(id, ["Person"], {}) for id in (alice, bob))
        e = Edge("KNOWS", from_=alice, to=bob, properties={"since": 2020})
        assert result.into(Followed) == [Followed(a, e, bob)]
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
            return [row["name"] for row in found.rows]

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
        with pytest.raises(errors.QueryFailedError):
            await db.gql("MATCH (r:Robot) SET r.name = 1 / 0")
        assert await names() == ["R2", "R3"]
        await db.gql("MATCH (r:Robot) DETACH DELETE r")
        assert await names() == []


async def test_a_query_that_cannot_be_answered_says_why(node: Node) -> None:
    async with opened(node) as db:
        for query in ("MATCH", "RETURN $missing", "RETURN 1 AS a, 2 AS a"):
            with pytest.raises(errors.InvalidArgumentError):
                await db.gql(query)
        with pytest.raises(errors.QueryFailedError):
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
    read = QueryResult(columns, [dict(zip(columns, row, strict=True))]).into(Everything)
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
        (UUID, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        (list[int], ["a"]),
        (list[int], "a"),
        (dict[str, int], {"a": "b"}),
        (int | None, "a"),
        (Inner, {"a": "b"}),
        (Inner, 1),
        (dt.date, temporal.DateTime(0, 0)),
        (dt.datetime, temporal.Date(0)),
        (dt.date, temporal.Date((1 << 31) - 1)),
        (dt.timedelta, temporal.Duration(1, 0)),
        (dt.date, "2026-12-24"),
        (temporal.Date, temporal.Time(0)),
    ],
)
def test_a_value_of_another_type_is_mistyped(kind: Any, value: Any) -> None:
    row = type("Row", (), {"__annotations__": {"field": kind}})
    with pytest.raises(DecodeError, match="field: "):
        QueryResult(("field",), [{"field": value}]).into(dataclass(row))


def test_what_no_value_can_be_read_as_is_refused() -> None:
    result = QueryResult(("a",), [{"a": 1}])
    with pytest.raises(TypeError, match="is no dataclass"):
        result.into(int)
    for kind in (set[int], dict[int, int], complex):
        row = type("Row", (), {"__annotations__": {"a": kind}})
        with pytest.raises(TypeError):
            result.into(dataclass(row))
    with pytest.raises(DecodeError, match="there is no n"):
        result.into(Count)

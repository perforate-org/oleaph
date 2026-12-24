"""Queries and their results.

A query goes as its text, in its language, and its parameters, a result comes as
its columns and its rows. ``driver/src/query.rs`` is the other side.
"""

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any

from ._frame import UNSIGNED, Reader, sized
from ._shape import row_reader
from ._value import (
    QueryParameter,
    QueryValue,
    decode_value,
    encode_record,
    encode_value,
)
from .nodes import NodeId

# The languages of queries, as `Text` of `oleaph-gql` numbers them.
_GQL = b"\x01"
_SQL = b"\x02"


@dataclass(frozen=True, slots=True)
class Node:
    """A node: its id, and its labels and properties by their names."""

    id: NodeId
    labels: list[str]
    properties: dict[str, Any]


@dataclass(frozen=True, slots=True)
class Edge:
    """An edge: the name of its label, and the nodes it leads from and to."""

    label: str
    from_: NodeId
    to: NodeId


@dataclass(frozen=True, slots=True)
class Path:
    """A path: its nodes in order, and the edges between them."""

    nodes: list[Node]
    edges: list[Edge]


@dataclass(frozen=True, slots=True)
class QueryResult:
    """What a query answers: rows, each a ``dict`` of its columns by their names.

    A node, an edge and a path are records,
    which :meth:`into` reads as a :class:`Node`, an :class:`Edge` and a
    :class:`Path`.
    """

    columns: tuple[str, ...]
    rows: list[dict[str, QueryValue]]

    def into[R](self, row: type[R]) -> list[R]:
        """The rows as ``row``, a dataclass whose fields are names of columns.

        Each value is checked to be what its field says::

            @dataclass
            class Person:
                name: str
                age: int | None

            result.into(Person)

        A field may be ``bool``, ``int``, ``float``, ``str``, ``bytes``,
        ``Decimal``, one of ``datetime`` or of ``oleaph.temporal``, ``NodeId``,
        ``Node``, ``Edge``, ``Path``, a ``list`` or ``dict`` of them, another
        dataclass for a record, or a union. One named by a word of Python's own
        ends in ``_``, as ``from_``. It fails as ``TypeMismatchError`` when there is no
        such column or a value is of another type.
        """
        read = row_reader(row)
        return [read(each) for each in self.rows]


def encode_gql(text: str, parameters: Mapping[str, QueryParameter]) -> bytes:
    """Lays out the query ``text``, in GQL, with ``parameters`` by their names."""
    return _GQL + sized(text.encode()) + encode_record(parameters)


def encode_sql(text: str, parameters: Sequence[QueryParameter]) -> bytes:
    """Lays out the query ``text``, in SQL, with ``parameters``, ``$1`` first."""
    return _SQL + sized(text.encode()) + encode_value(parameters)


def decode_result(read: Reader) -> QueryResult:
    """The result that ``read`` holds."""
    columns = (*read.many(Reader.text),)
    count = read.one(UNSIGNED)
    rows = [{column: decode_value(read) for column in columns} for _ in range(count)]
    return QueryResult(columns, rows)

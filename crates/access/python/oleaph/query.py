"""The results of queries.

One comes as its columns and its rows. ``gql/src/query/frame.rs`` is the other
side.
"""

from dataclasses import dataclass
from typing import Any

from ._frame import BYTE, Reader
from ._lines import Layout
from ._shape import row_reader
from ._value import QueryValue, decode_value, padded
from .nodes import NodeId


@dataclass(frozen=True, slots=True)
class Node:
    """A node: its id, and its labels and properties by their names."""

    id: NodeId
    labels: list[str]
    properties: dict[str, Any]


@dataclass(frozen=True, slots=True)
class Edge:
    """An edge: its label, the nodes it leads from and to, and its properties."""

    label: str
    from_: NodeId
    to: NodeId
    properties: dict[str, Any]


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
    :class:`Path`. A ``Decimal`` has at least the digits after the point that
    its column is declared with: 2.5 is ``Decimal("2.50")`` in one of
    ``DECIMAL(10, 2)``. It may have up to 38 digits, and Python's own
    arithmetic rounds to 28 unless ``decimal.getcontext().prec`` is higher.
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
        ``Decimal``, ``UUID``, an interface or a network of ``ipaddress``,
        one of ``datetime`` or of ``oleaph.temporal``,
        ``NodeId``, ``Node``, ``Edge``, ``Path``, a ``list`` or ``dict`` of
        them, another dataclass for a record, or a union. One named by a word
        of Python's own ends in ``_``, as ``from_``. It fails as ``DecodeError`` when there is no
        such column or a value is of another type.
        """
        read = row_reader(row)
        return [read(each) for each in self.rows]


def decode_columns(read: Reader) -> Layout[dict[str, QueryValue]]:
    """The columns that are next in ``read``, and what reads a row of them."""
    columns = read.many(lambda each: (each.text(), each.one(BYTE)))

    def row(read: Reader) -> dict[str, QueryValue]:
        return {name: padded(decode_value(read), scale) for name, scale in columns}

    return Layout((*(name for name, _ in columns),), row)


def decode_result(read: Reader) -> QueryResult:
    """The result that ``read`` holds."""
    names, row = decode_columns(read)
    return QueryResult((*names,), read.many(row))

# Made of ../stream.py by scripts/sync.py: change that one.
"""Answers that come row by row."""

from collections.abc import Callable, Generator, Iterable
from typing import TYPE_CHECKING

from oleaph import _ask
from oleaph._frame import Reader
from oleaph._shape import row_reader
from oleaph._told import Told
from oleaph._value import QueryParameter, QueryValue
from oleaph.query import QueryResult, decode_result

if TYPE_CHECKING:
    from . import _native


class RowStream[T]:
    """The rows of an answer, which come as a loop asks for them.

    None of them is kept::

        for row in db.stream.gql("MATCH (o:Order) RETURN o.item AS item"):
            print(row["item"], file=file)

    There may be more of them than fit into the memory, and than one query
    answers otherwise. All are of one moment: that at which the loop began, and
    another loop asks again. Some are read before the loop comes to them. Shards
    remember a moment for a while only, though: a loop that is much slower than
    the space changes fails as ``SnapshotExpiredError``.

    ``break`` ends it. So does whatever cancels it, as ``oleaph.sync.timeout``.
    """

    __slots__ = ("_pages", "_read")

    def __init__(
        self,
        pages: Callable[[], Generator[QueryResult]],
        read: Callable[[QueryResult], Iterable[T]],
    ) -> None:
        self._pages = pages
        self._read = read

    def __iter__(self) -> Generator[T]:
        """The rows as of now."""
        for page in self._pages():
            yield from self._read(page)

    def into[R](self, row: type[R]) -> "RowStream[R]":
        """The rows as ``row``, a dataclass, as :meth:`QueryResult.into` has it."""
        read = row_reader(row)
        return RowStream(self._pages, lambda page: map(read, page.rows))


class StreamView:
    """Queries of a space's graph whose answers come row by row, as ``Space.stream``.

    They change nothing.
    """

    __slots__ = ("_graph", "_told")

    def __init__(self, graph: "_native.Graph", told: Told) -> None:
        self._graph = graph
        self._told = told

    def gql(
        self, query: str, /, **parameters: QueryParameter
    ) -> RowStream[dict[str, QueryValue]]:
        """The rows that the graph answers ``query`` with, as ``Space.gql`` does."""
        return self._rows(_ask.gql(query, parameters))

    def sql(
        self, query: str, /, *parameters: QueryParameter
    ) -> RowStream[dict[str, QueryValue]]:
        """The rows that the graph answers ``query`` with, as ``Space.sql`` does."""
        return self._rows(_ask.sql(query, parameters))

    def _rows(self, asked: bytes) -> RowStream[dict[str, QueryValue]]:
        return RowStream(lambda: self._paged(asked), lambda page: page.rows)

    def _paged(self, asked: bytes) -> Generator[QueryResult]:
        rows = self._graph.stream(asked)
        # The call is what there is until the first rows come.
        with self._told.call(_ask.operation(asked), asked=asked):
            page = rows.next()
        while page is not None:
            yield decode_result(Reader(page))
            page = rows.next()

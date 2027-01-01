# Made of ../live.py by scripts/sync.py: change that one.
"""Answers that a program is given again whenever they change."""

from abc import ABC, abstractmethod
from collections.abc import Callable, Generator, Mapping, Sequence
from dataclasses import dataclass
from itertools import accumulate, pairwise
from typing import TYPE_CHECKING, Any, NamedTuple, Unpack, cast, overload, override

from oleaph import _ask
from oleaph._frame import UNSIGNED, Reader, sized
from oleaph._lines import (
    Added,
    Answered,
    Change,
    Layout,
    Line,
    Modified,
    Removed,
    changes,
    follow,
)
from oleaph._shape import row_reader
from oleaph._value import QueryParameter, QueryValue, encode_value
from oleaph._window import encode_window, entry, read_value
from oleaph.errors import DecodeError
from oleaph.maps import Map, RangeOptions
from oleaph.query import QueryResult, decode_columns

if TYPE_CHECKING:
    from . import _native

type _Row = dict[str, QueryValue]


class _Question[R](NamedTuple):
    """What is asked, and how the rows that answer it are read."""

    ask: "Callable[[_native.Live], None]"
    layout: Callable[[Reader], Layout[R]]


def _plain[R](row: Callable[[Reader], R]) -> Callable[[Reader], Layout[R]]:
    """Rows that have no columns, each as ``row`` reads it."""
    return lambda _: Layout((), row)


def _itself[T](row: T) -> T:
    return row


type _Shown[T] = Callable[[Sequence[Answered[Any]]], T]
"""What a loop makes of the answers that it is told, one after another."""


class Live[T](ABC):
    """An answer that is told again whenever it changes.

    A loop over it goes on until the program leaves it::

        for result in db.live.gql("MATCH (o:Order) RETURN o.item AS item"):
            show(result.rows)  # first as it is now, then each time it is another

    No change is missed: the shards tell of it. A loop that takes longer than
    the changes do gets the newest answer next, not each one between, and one
    that comes to the same as before is not told. While no node can be reached,
    the loop waits. It fails when the question itself does, as a query that is
    not valid, and as ``ClosedError`` once the cluster is closed.

    ``break`` ends it. So does whatever cancels it, as ``oleaph.sync.timeout``.
    """

    __slots__ = ()

    @abstractmethod
    def __iter__(self) -> Generator[T]:
        """The answers from now on."""


class _Followed[T](Live[T]):
    """What some questions come to, as what ``shown`` begins puts it together."""

    __slots__ = ("begin", "questions", "shown")

    def __init__(
        self,
        begin: "Callable[[], _native.Live]",
        questions: Sequence[_Question[Any]],
        shown: Callable[[], _Shown[T]],
    ) -> None:
        self.begin = begin
        self.questions = questions
        self.shown = shown

    @override
    def __iter__(self) -> Generator[T]:
        live = self.begin()
        for question in self.questions:
            question.ask(live)
        shown = self.shown()
        answers: dict[int, Answered[Any]] = {}
        while True:
            changed = Reader(live.next())
            while changed.more:
                place: int = changed.one(UNSIGNED)
                layout = self.questions[place].layout
                told = Reader(changed.bytes())
                answers[place] = follow(told, layout, answers.get(place))
            yield shown([answers[place] for place in range(len(self.questions))])


def _together(
    begin: "Callable[[], _native.Live]", lives: Sequence[Live[Any]]
) -> Live[tuple[Any, ...]]:
    followed = [cast("_Followed[Any]", live) for live in lives]
    ends = accumulate((len(live.questions) for live in followed), initial=0)
    parts = [*zip(followed, pairwise(ends), strict=True)]

    def shown() -> _Shown[tuple[Any, ...]]:
        each = [(live.shown(), at, end) for live, (at, end) in parts]
        return lambda answers: tuple(one(answers[at:end]) for one, at, end in each)

    return _Followed(begin, [one for live in followed for one in live.questions], shown)


def _kept[R, A](make: Callable[[Answered[R]], A]) -> _Shown[A]:
    """What ``make`` makes of the one answer: the same object until it is another."""
    last: tuple[Answered[R], A] | None = None

    def shown(answers: Sequence[Answered[Any]]) -> A:
        nonlocal last
        (told,) = answers
        if last is None or last[0] is not told:
            last = (told, make(told))
        return last[1]

    return shown


class _Rows[R, T]:
    """The rows that a loop was told last, as it is shown them."""

    __slots__ = ("lines", "shown")

    def __init__(self, shown: Callable[[R], T]) -> None:
        self.shown = shown
        self.lines: dict[Line[R], T] = {}

    def follow(self, told: Answered[R]) -> list[T]:
        """Those of ``told``: the same objects as before, if they are as before."""
        had = self.lines
        self.lines = {
            line: had[line] if line in had else self.shown(line.row)
            for line in told.lines
        }
        return [*self.lines.values()]


@dataclass(frozen=True, slots=True)
class Changed[T]:
    """An answer, with what is another in it than in the one told before.

    Every row is ``Added`` at first. ``changes`` is empty when rows only changed
    places.
    """

    rows: list[T]
    changes: list[Change[T]]


def _following[R, T](
    live: "_Asking[R, T]",
    key: Callable[[Answered[R]], Callable[[R], object]] | None,
) -> Live[Changed[T]]:
    """What ``live`` asks, with what changed.

    ``key`` says by what of a row it is the same one.
    """

    def begin() -> _Shown[Changed[T]]:
        rows = _Rows(live.shown)

        def shown(answers: Sequence[Answered[Any]]) -> Changed[T]:
            (told,) = answers
            had: Mapping[Line[R], T] = rows.lines
            now = rows.follow(told)
            became = changes(had, told.lines, None if key is None else key(told))

            def of(change: Change[Line[R]]) -> Change[T]:
                match change:
                    case Added(line):
                        return Added(rows.lines[line])
                    case Modified(line, before):
                        return Modified(rows.lines[line], had[before])
                    case Removed(line):
                        return Removed(had[line])

            return Changed(now, [of(change) for change in became])

        return shown

    return _Followed(live.begin, [live.question], begin)


class _Asking[R, T](NamedTuple):
    """Asks one question, whose rows are read as ``R`` and shown as ``T`` each."""

    begin: "Callable[[], _native.Live]"
    question: _Question[R]
    shown: Callable[[R], T]


class _LiveRows[T, A](_Followed[A]):
    """The rows that answer a query, which ``made`` makes an answer of."""

    __slots__ = ("_asking",)

    def __init__(
        self,
        asking: _Asking[_Row, T],
        made: Callable[[Sequence[str], list[T]], A],
    ) -> None:
        def make() -> Callable[[Answered[_Row]], A]:
            rows = _Rows(asking.shown)
            return lambda told: made(told.layout.names, rows.follow(told))

        super().__init__(asking.begin, [asking.question], lambda: _kept(make()))
        self._asking = asking

    def changes(self, *key: str) -> Live[Changed[T]]:
        """The same, and what became of each row since the loop was told last.

        ::

            query = "MATCH (o:Order {open: true}) RETURN o.id AS id, o.item AS item"
            for orders in db.live.gql(query).changes("id"):
                for change in orders.changes:
                    match change:
                        case Added(row) | Modified(row):
                            show(row)  # what a modified one was is change.before
                        case Removed(row):
                            hide(row["id"])

        ``key`` names the columns that say which row is the same one as before.
        Without any, a row with another value is another row: one that is
        removed, and one that is added. A loop that is slow is told what became
        of the rows since it was told last, not each step between.
        """
        if not key:
            return _following(self._asking, None)

        def named(told: Answered[_Row]) -> Callable[[_Row], object]:
            for name in key:
                if name not in told.layout.names:
                    raise DecodeError(f"there is no {name}")
            return lambda row: b"".join([encode_value(row[name]) for name in key])

        return _following(self._asking, named)


class LiveRows[T](_LiveRows[T, list[T]]):
    """The rows that answer a query, told again whenever they change."""

    __slots__ = ()

    def __init__(self, asking: _Asking[_Row, T]) -> None:
        super().__init__(asking, lambda _, rows: rows)


class LiveResult(_LiveRows[dict[str, QueryValue], QueryResult]):
    """The result of a query, told again whenever it changes, as :class:`Live`."""

    __slots__ = ()

    def __init__(
        self, begin: "Callable[[], _native.Live]", question: _Question[_Row]
    ) -> None:
        super().__init__(
            _Asking(begin, question, _itself),
            lambda names, rows: QueryResult((*names,), rows),
        )

    def into[R](self, row: type[R]) -> LiveRows[R]:
        """Its rows as ``row``, a dataclass, as :meth:`QueryResult.into` has it."""
        asking = self._asking
        typed = _Asking(asking.begin, asking.question, row_reader(row))
        return LiveRows(typed)


class LiveRange[K, V](_Followed[list[tuple[K, V]]]):
    """The entries of a range of a map, told again whenever they change."""

    __slots__ = ("_asking", "_map")

    def __init__(
        self, asking: _Asking[tuple[K, V], tuple[K, V]], map: Map[K, V]
    ) -> None:
        def make(told: Answered[tuple[K, V]]) -> list[tuple[K, V]]:
            return [line.row for line in told.lines]

        super().__init__(asking.begin, [asking.question], lambda: _kept(make))
        self._asking = asking
        self._map = map

    def changes(self) -> Live[Changed[tuple[K, V]]]:
        """The same, and what became of each entry since the loop was told last.

        It is told as :meth:`LiveRows.changes` has it. A row is an entry,
        ``(key, value)``, and one whose value is another was modified.
        """
        return _following(self._asking, lambda _: lambda entry: self._map.key(entry[0]))


class LiveView:
    """Queries of a space's graph that are followed, as ``Space.live``."""

    __slots__ = ("_graph",)

    def __init__(self, graph: "_native.Graph") -> None:
        self._graph = graph

    def gql(self, query: str, /, **parameters: QueryParameter) -> LiveResult:
        """What the graph answers ``query``, as ``Space.gql`` does."""
        return self._query(_ask.gql(query, parameters))

    def sql(self, query: str, /, *parameters: QueryParameter) -> LiveResult:
        """What the graph answers ``query``, as ``Space.sql`` does."""
        return self._query(_ask.sql(query, parameters))

    @overload
    def all[A](self, a: Live[A], /) -> Live[tuple[A]]: ...
    @overload
    def all[A, B](self, a: Live[A], b: Live[B], /) -> Live[tuple[A, B]]: ...
    @overload
    def all[A, B, C](
        self, a: Live[A], b: Live[B], c: Live[C], /
    ) -> Live[tuple[A, B, C]]: ...
    @overload
    def all[A, B, C, D](
        self, a: Live[A], b: Live[B], c: Live[C], d: Live[D], /
    ) -> Live[tuple[A, B, C, D]]: ...
    @overload
    def all[T](self, *lives: Live[T]) -> Live[tuple[T, ...]]: ...
    def all(self, *lives: Live[Any]) -> Live[Any]:
        """The answers to several questions, whenever any of them changes.

        They are told together, all of them as of one moment::

            said = db.live.range(messages, prefix=(id,))
            for room, lines in db.live.all(db.live.get(rooms, id), said):
                show(room, lines)  # never a line of a room that is not there yet

        They may be of several spaces, and of several users
        (``Space.for_user``). An answer that did not change is the same object
        as before.
        """
        if not lives:
            raise ValueError("there is nothing to follow")
        return _together(self._graph.live, lives)

    def _query(self, asked: bytes) -> LiveResult:
        def ask(live: "_native.Live") -> None:
            live.query(self._graph, asked)

        return LiveResult(self._graph.live, _Question(ask, decode_columns))


class LiveSpace(LiveView):
    """What a space holds, followed: its maps too."""

    __slots__ = ("_space",)

    def __init__(self, space: "_native.Space") -> None:
        super().__init__(space.graph())
        self._space = space

    def get[K, V](self, map: Map[K, V], key: K) -> Live[V | None]:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none."""
        return self._values(map, [key], lambda values: values[0])

    def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> Live[list[V | None]]:
        """The values ``keys`` of ``map`` hold, in their order."""
        return self._values(map, keys, lambda values: values)

    def _values[K, V, A](
        self, map: Map[K, V], keys: Sequence[K], shown: Callable[[list[V | None]], A]
    ) -> Live[A]:
        asked = b"".join([sized(map.key(key)) for key in keys])

        def ask(live: "_native.Live") -> None:
            live.get_many(self._space, asked)

        def value(read: Reader) -> V | None:
            return read_value(map, read.held())

        def make(told: Answered[V | None]) -> A:
            return shown([line.row for line in told.lines])

        return _Followed(
            self._graph.live, [_Question(ask, _plain(value))], lambda: _kept(make)
        )

    def range[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> LiveRange[K, V]:
        """The entries of ``map`` that ``options`` ask for, as ``Space.range``."""
        asked = encode_window(map, options)

        def ask(live: "_native.Live") -> None:
            if asked is None:
                # Nothing can lie in it, as of no keys.
                live.get_many(self._space, b"")
            else:
                live.range(self._space, asked)

        def row(read: Reader) -> tuple[K, V]:
            return entry(map, read)

        asking = _Asking(self._graph.live, _Question(ask, _plain(row)), _itself)
        return LiveRange(asking, map)

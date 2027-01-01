# Made of ../live.py by scripts/sync.py: change that one.
"""Answers that a program is given again whenever they change."""

from abc import ABC, abstractmethod
from collections.abc import Callable, Generator, Sequence
from itertools import accumulate, pairwise
from typing import TYPE_CHECKING, Any, NamedTuple, Unpack, cast, overload, override

from oleaph import _ask
from oleaph._frame import UNSIGNED, Reader, sized
from oleaph._value import QueryParameter
from oleaph._window import encode_window, entries, read_value
from oleaph.maps import Map, RangeOptions
from oleaph.query import QueryResult, decode_result

if TYPE_CHECKING:
    from . import _native


class _Question(NamedTuple):
    """What is asked, and how what answers it is read."""

    ask: "Callable[[_native.Live], None]"
    read: Callable[[Reader], Any]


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
    """What some questions come to, as ``shown`` puts their answers together."""

    __slots__ = ("begin", "questions", "shown")

    def __init__(
        self,
        begin: "Callable[[], _native.Live]",
        questions: Sequence[_Question],
        shown: Callable[[Sequence[Any]], T],
    ) -> None:
        self.begin = begin
        self.questions = questions
        self.shown = shown

    @override
    def __iter__(self) -> Generator[T]:
        live = self.begin()
        for question in self.questions:
            question.ask(live)
        answers: list[Any] = [None] * len(self.questions)
        while True:
            changed = Reader(live.next())
            while changed.more:
                place: int = changed.one(UNSIGNED)
                answers[place] = self.questions[place].read(Reader(changed.bytes()))
            yield self.shown(answers)


def _together(
    begin: "Callable[[], _native.Live]", lives: Sequence[Live[Any]]
) -> Live[tuple[Any, ...]]:
    followed = [cast("_Followed[Any]", live) for live in lives]
    ends = accumulate((len(live.questions) for live in followed), initial=0)
    parts = [*zip(followed, pairwise(ends), strict=True)]

    def shown(answers: Sequence[Any]) -> tuple[Any, ...]:
        return tuple(live.shown(answers[at:end]) for live, (at, end) in parts)

    return _Followed(begin, [one for live in followed for one in live.questions], shown)


class LiveView:
    """Queries of a space's graph that are followed, as ``Space.live``."""

    __slots__ = ("_graph",)

    def __init__(self, graph: "_native.Graph") -> None:
        self._graph = graph

    def gql(self, query: str, /, **parameters: QueryParameter) -> Live[QueryResult]:
        """What the graph answers ``query``, as ``Space.gql`` does."""
        return self._query(_ask.gql(query, parameters))

    def sql(self, query: str, /, *parameters: QueryParameter) -> Live[QueryResult]:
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

    def _query(self, asked: bytes) -> Live[QueryResult]:
        return self._follow(lambda live: live.query(self._graph, asked), decode_result)

    def _follow[T](
        self, ask: "Callable[[_native.Live], None]", read: Callable[[Reader], T]
    ) -> Live[T]:
        question = _Question(ask, read)
        return _Followed(
            self._graph.live, [question], lambda answers: cast("T", answers[0])
        )


class LiveSpace(LiveView):
    """What a space holds, followed: its maps too."""

    __slots__ = ("_space",)

    def __init__(self, space: "_native.Space") -> None:
        super().__init__(space.graph())
        self._space = space

    def get[K, V](self, map: Map[K, V], key: K) -> Live[V | None]:
        """The value ``key`` of ``map`` holds, or ``None`` if it holds none."""
        asked = sized(map.key(key))
        return self._follow(
            lambda live: live.get_many(self._space, asked),
            lambda read: read_value(map, read.held()),
        )

    def get_many[K, V](self, map: Map[K, V], keys: Sequence[K]) -> Live[list[V | None]]:
        """The values ``keys`` of ``map`` hold, in their order."""
        asked = b"".join([sized(map.key(key)) for key in keys])
        count = len(keys)
        return self._follow(
            lambda live: live.get_many(self._space, asked),
            lambda read: [read_value(map, read.held()) for _ in range(count)],
        )

    def range[K, V](
        self, map: Map[K, V], **options: Unpack[RangeOptions[K]]
    ) -> Live[list[tuple[K, V]]]:
        """The entries of ``map`` that ``options`` ask for, as ``Space.range``."""
        asked = encode_window(map, options)
        if asked is None:
            # Nothing can lie in it, as of no keys.
            return self._follow(
                lambda live: live.get_many(self._space, b""), lambda _: []
            )
        return self._follow(
            lambda live: live.range(self._space, asked),
            lambda read: [*entries(map, read)],
        )

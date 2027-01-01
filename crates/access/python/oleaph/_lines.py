"""Answers as rows, of which only those come that are others.

``driver/src/link/told.rs`` is the other side.
"""

from collections import defaultdict, deque
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from typing import NamedTuple

from ._frame import BYTE, UNSIGNED, Reader

_SAME = 0
"""What says that rows are where they were, and not that they follow."""


@dataclass(frozen=True, slots=True, eq=False)
class Line[R]:
    """A row of an answer. It is the same object in every answer that has it."""

    row: R
    data: bytes


class Layout[R](NamedTuple):
    """What the columns of an answer are called, if it has any, and how a row is read."""

    names: Sequence[str]
    row: Callable[[Reader], R]


@dataclass(frozen=True, slots=True, eq=False)
class Answered[R]:
    """An answer as it was told last."""

    head: bytes
    layout: Layout[R]
    lines: Sequence[Line[R]]


def follow[R](
    read: Reader, layout: Callable[[Reader], Layout[R]], last: Answered[R] | None
) -> Answered[R]:
    """The answer that ``read`` tells to whoever was told ``last``.

    It is ``last`` itself if it is no other.
    """
    head = read.bytes()
    before = last if last is not None and last.head == head else None
    of = layout(Reader(head)) if before is None else before.layout
    had = () if before is None else before.lines
    lines: list[Line[R]] = []
    others = 0
    while read.more:
        if read.one(BYTE) == _SAME:
            at, count = read.one(UNSIGNED), read.one(UNSIGNED)
            lines.extend(had[at : at + count])
        else:
            count = read.one(UNSIGNED)
            others += count
            lines.extend(Line(*read.spanned(of.row)) for _ in range(count))
    if others == len(lines):
        # None is said to be as before when another node goes on, which does not
        # know what the one before it told.
        known = _named(had, lambda line: line.data)
        lines = [_taken(known, line.data) or line for line in lines]
    if before is not None and lines == [*had]:
        return before
    return Answered(head, of, lines)


@dataclass(frozen=True, slots=True)
class Added[T]:
    """A row that the answer did not have, or an entry of a map, ``(key, value)``."""

    row: T


@dataclass(frozen=True, slots=True)
class Modified[T]:
    """A row that is another than it was ``before``."""

    row: T
    before: T


@dataclass(frozen=True, slots=True)
class Removed[T]:
    """A row that the answer has no more, as it was."""

    row: T


type Change[T] = Added[T] | Modified[T] | Removed[T]
"""What became of a row."""


def changes[R](
    before: Iterable[Line[R]],
    after: Iterable[Line[R]],
    key: Callable[[R], object] | None = None,
) -> list[Change[Line[R]]]:
    """What became of the rows ``before`` in those of ``after``.

    First are those removed, then the others in their order. Rows of the same
    ``key`` are one that was modified: of several, the first is the first.
    """
    gone = dict.fromkeys(before)
    come = [line for line in after if gone.pop(line, line) is not None]
    if key is None:
        return [*map(Removed, gone), *map(Added, come)]
    were = _named(gone, lambda line: key(line.row))
    others: list[Change[Line[R]]] = []
    for line in come:
        was = _taken(were, key(line.row))
        if was is None:
            others.append(Added(line))
        else:
            del gone[was]
            others.append(Modified(line, was))
    return [*map(Removed, gone), *others]


type _Named[R] = dict[object, deque[Line[R]]]
"""Lines by names, of which several may have the same."""


def _named[R](lines: Iterable[Line[R]], name: Callable[[Line[R]], object]) -> _Named[R]:
    named: _Named[R] = defaultdict(deque)
    for line in lines:
        named[name(line)].append(line)
    return named


def _taken[R](named: _Named[R], name: object) -> Line[R] | None:
    """The first that goes by ``name`` and was not taken, if there is one."""
    alike = named.get(name)
    return alike.popleft() if alike else None

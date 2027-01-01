"""What becomes of the rows of an answer."""

import random
from collections import Counter

from oleaph._frame import BYTE, UNSIGNED, Reader, sized
from oleaph._lines import (
    Added,
    Answered,
    Layout,
    Line,
    Modified,
    Removed,
    changes,
    follow,
)


def same(at: int, count: int) -> bytes:
    """Rows that are where they were."""
    return BYTE.pack(0) + UNSIGNED.pack(at) + UNSIGNED.pack(count)


def other(*rows: str) -> bytes:
    """Rows that were not there."""
    laid = b"".join(sized(row.encode()) for row in rows)
    return BYTE.pack(1) + UNSIGNED.pack(len(rows)) + laid


def layout(_: Reader) -> Layout[str]:
    return Layout((), Reader.text)


def told(
    *runs: bytes, last: Answered[str] | None = None, head: bytes = b"head"
) -> Answered[str]:
    """What ``runs`` tell of an answer to whoever was told ``last``."""
    return follow(Reader(sized(head) + b"".join(runs)), layout, last)


def rows(answer: Answered[str]) -> list[str]:
    return [line.row for line in answer.lines]


def test_an_answer_is_what_was_told_before_and_what_is_new() -> None:
    first = told(other("a", "b", "c"))
    after = told(same(2, 1), other("x", "y"), same(0, 1), last=first)
    assert rows(after) == ["c", "x", "y", "a"]
    assert after.lines[0] is first.lines[2]
    assert rows(told(last=after)) == []


def test_an_answer_told_from_the_start_is_known_again() -> None:
    first = told(other("a", "b", "b"))
    assert told(other("a", "b", "b"), last=first) is first
    after = told(other("b", "x", "b", "b"), last=first)
    known = [line in first.lines for line in after.lines]
    assert known == [True, False, True, False]
    others = told(other("a"), last=first, head=b"others")
    assert others.lines[0] not in first.lines


def test_what_became_of_the_rows_makes_the_new_ones_of_the_old() -> None:
    chance = random.Random(7)

    def line() -> Line[str]:
        row = f"{chance.randrange(3)}{chance.randrange(3)}"
        return Line(row, row.encode())

    for _ in range(500):
        before = [line() for _ in range(chance.randrange(6))]
        stay = [one for one in before if chance.randrange(2)]
        after = stay + [line() for _ in range(chance.randrange(4))]
        held = Counter(one.row for one in before)
        for change in changes(before, after, lambda row: row[0]):
            match change:
                case Removed(row):
                    held[row.row] -= 1
                case Added(row):
                    held[row.row] += 1
                case Modified(row, was):
                    assert row.row[0] == was.row[0]
                    held[was.row] -= 1
                    held[row.row] += 1
            assert min(held.values()) >= 0
        assert +held == Counter(one.row for one in after)


def test_rows_that_changed_places_did_not_change() -> None:
    first = told(other("a", "b")).lines
    assert changes(first, first[::-1]) == []

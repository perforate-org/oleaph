"""Dates, times and durations as queries know them, to the nanosecond.

A query's result holds these, since Python's own end at the microsecond and
the year 9999: ``to_python`` gives those, any part of a microsecond dropped,
and ``str`` the text ISO 8601 has for it. A parameter may be one of either.
"""

import datetime as python
from dataclasses import dataclass
from typing import Self

_DAY = 86_400
_NANOS = 1_000_000_000
_PER_MICRO = 1000
_EPOCH = python.datetime(1970, 1, 1)
_ERA = 146_097
"""How many days 400 years have, after which the calendar repeats."""


def _shown(seconds: int, nanos: int) -> python.datetime:
    """What a clock shows ``seconds`` and ``nanos`` after 1970 began on it."""
    since = python.timedelta(seconds=seconds, microseconds=nanos // _PER_MICRO)
    return _EPOCH + since


def _since(shown: python.datetime) -> tuple[int, int]:
    """The seconds and nanoseconds :func:`_shown` takes."""
    since = shown.replace(tzinfo=None) - _EPOCH
    return since.days * _DAY + since.seconds, since.microseconds * _PER_MICRO


def _zone(offset: int) -> python.timezone:
    return python.timezone(python.timedelta(seconds=offset))


def _offset(zoned: python.datetime | python.time) -> int:
    """How many seconds ahead of UTC the zone of ``zoned`` is."""
    offset = zoned.utcoffset()
    if offset is None:
        raise ValueError(f"{zoned!r} has no offset from UTC")
    return offset // python.timedelta(seconds=1)


def _day(days: int) -> str:
    """The day ``days`` after the first of 1970, of any year."""
    near = _EPOCH.date() + python.timedelta(days=days % _ERA)
    year = near.year + days // _ERA * 400
    written = f"{year:04}" if 0 <= year <= python.MAXYEAR else f"{year:+07}"
    return f"{written}-{near.month:02}-{near.day:02}"


def _fraction(nanos: int) -> str:
    """The fraction of a second that ``nanos`` are, after its point."""
    return "" if nanos == 0 else f".{nanos:09}".rstrip("0")


def _clock(nanos: int) -> str:
    """What a clock shows ``nanos`` after midnight."""
    minutes, seconds = divmod(nanos // _NANOS, 60)
    shown = f"{minutes // 60:02}:{minutes % 60:02}:{seconds:02}"
    return shown + _fraction(nanos % _NANOS)


def _calendar(seconds: int, nanos: int) -> str:
    """What :func:`_shown` gives, as text and of any year."""
    days, of_day = divmod(seconds, _DAY)
    return f"{_day(days)}T{_clock(of_day * _NANOS + nanos)}"


def _ahead(offset: int) -> str:
    """How far ahead of UTC a zone is, ``offset`` being seconds."""
    minutes, seconds = divmod(abs(offset), 60)
    sign = "-" if offset < 0 else "+"
    whole = f"{sign}{minutes // 60:02}:{minutes % 60:02}"
    return whole if seconds == 0 else f"{whole}:{seconds:02}"


def _of_day(shown: python.time) -> int:
    """How many nanoseconds after midnight ``shown`` is."""
    seconds = (shown.hour * 60 + shown.minute) * 60 + shown.second
    return seconds * _NANOS + shown.microsecond * _PER_MICRO


@dataclass(frozen=True, slots=True)
class Date:
    """A day, counted from the first of 1970."""

    days: int

    @classmethod
    def of(cls, date: python.date) -> Self:
        return cls((date - _EPOCH.date()).days)

    def to_python(self) -> python.date:
        return _EPOCH.date() + python.timedelta(days=self.days)

    def __str__(self) -> str:
        return _day(self.days)


@dataclass(frozen=True, slots=True)
class Time:
    """A time of day in UTC, in nanoseconds after midnight."""

    nanos: int

    def to_python(self) -> python.time:
        return _shown(0, self.nanos).time().replace(tzinfo=python.UTC)

    def __str__(self) -> str:
        return f"{_clock(self.nanos)}Z"


@dataclass(frozen=True, slots=True)
class LocalTime:
    """What a clock shows, not where, in nanoseconds after midnight."""

    nanos: int

    @classmethod
    def of(cls, time: python.time) -> Self:
        return cls(_of_day(time))

    def to_python(self) -> python.time:
        return _shown(0, self.nanos).time()

    def __str__(self) -> str:
        return _clock(self.nanos)


@dataclass(frozen=True, slots=True)
class DateTime:
    """A moment, in seconds after 1970 began in UTC and nanoseconds more."""

    seconds: int
    nanos: int

    def to_python(self) -> python.datetime:
        return _shown(self.seconds, self.nanos).replace(tzinfo=python.UTC)

    def __str__(self) -> str:
        return f"{_calendar(self.seconds, self.nanos)}Z"


@dataclass(frozen=True, slots=True)
class LocalDateTime:
    """What a calendar and a clock show, not where, counted as ``DateTime``."""

    seconds: int
    nanos: int

    @classmethod
    def of(cls, shown: python.datetime) -> Self:
        return cls(*_since(shown))

    def to_python(self) -> python.datetime:
        return _shown(self.seconds, self.nanos)

    def __str__(self) -> str:
        return _calendar(self.seconds, self.nanos)


@dataclass(frozen=True, slots=True)
class ZonedDateTime:
    """A moment, counted as ``DateTime``, in a zone ``offset`` seconds ahead
    of UTC.
    """

    seconds: int
    nanos: int
    offset: int

    @classmethod
    def of(cls, zoned: python.datetime) -> Self:
        seconds, nanos = _since(zoned)
        offset = _offset(zoned)
        return cls(seconds - offset, nanos, offset)

    def to_python(self) -> python.datetime:
        shown = _shown(self.seconds + self.offset, self.nanos)
        return shown.replace(tzinfo=_zone(self.offset))

    def __str__(self) -> str:
        shown = _calendar(self.seconds + self.offset, self.nanos)
        return shown + _ahead(self.offset)


@dataclass(frozen=True, slots=True)
class ZonedTime:
    """What a clock shows in a zone ``offset`` seconds ahead of UTC."""

    nanos: int
    offset: int

    @classmethod
    def of(cls, zoned: python.time) -> Self:
        return cls(_of_day(zoned), _offset(zoned))

    def to_python(self) -> python.time:
        return _shown(0, self.nanos).time().replace(tzinfo=_zone(self.offset))

    def __str__(self) -> str:
        return _clock(self.nanos) + _ahead(self.offset)


@dataclass(frozen=True, slots=True)
class Duration:
    """Months, whose days differ, and nanoseconds."""

    months: int
    nanos: int

    @classmethod
    def of(cls, delta: python.timedelta) -> Self:
        return cls(0, delta // python.timedelta(microseconds=1) * _PER_MICRO)

    def to_python(self) -> python.timedelta:
        """The time it takes; ``ValueError`` when it counts months."""
        if self.months != 0:
            raise ValueError("a month is no set time")
        return python.timedelta(microseconds=self.nanos // _PER_MICRO)

    def __str__(self) -> str:
        months, nanos = self.months, self.nanos
        sign = ""
        if months <= 0 and nanos <= 0 and (months, nanos) != (0, 0):
            sign, months, nanos = "-", -months, -nanos
        date = f"{sign}P{months}M" if months else f"{sign}P"
        if nanos == 0 and months:
            return date
        seconds, part = divmod(abs(nanos), _NANOS)
        return f"{date}T{'-' if nanos < 0 else ''}{seconds}{_fraction(part)}S"


type Temporal = (
    Date
    | Time
    | LocalTime
    | DateTime
    | LocalDateTime
    | ZonedDateTime
    | ZonedTime
    | Duration
)

type PythonTemporal = python.date | python.time | python.datetime | python.timedelta


def of(value: PythonTemporal) -> Temporal:
    """What ``value`` is to a query: one of a zone if it has one."""
    match value:
        case python.datetime():
            kind = LocalDateTime if value.tzinfo is None else ZonedDateTime
            return kind.of(value)
        case python.date():
            return Date.of(value)
        case python.time():
            return (LocalTime if value.tzinfo is None else ZonedTime).of(value)
        case python.timedelta():
            return Duration.of(value)

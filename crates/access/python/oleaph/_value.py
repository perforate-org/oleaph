"""How the values of queries lie as bytes.

They lie as ``leaph_gql``'s ``Value::to_binary_bytes`` lays them, a tag for
the type and then the value.
"""

import datetime
import struct
from collections.abc import Callable, Mapping, Sequence
from dataclasses import astuple
from decimal import Decimal
from enum import IntEnum
from struct import Struct
from typing import Any, cast

from . import temporal
from ._frame import BYTE, UNSIGNED, Reader, sized
from .errors import InternalError
from .temporal import PythonTemporal, Temporal

type QueryValue = (
    None
    | bool
    | int
    | float
    | str
    | bytes
    | Decimal
    | Temporal
    | list[QueryValue]
    | dict[str, QueryValue]
)
"""A value in the result of a query: a list, or a record as a ``dict``, holds more."""

type QueryParameter = (
    None
    | bool
    | int
    | float
    | str
    | bytes
    | Decimal
    | Temporal
    | PythonTemporal
    | Sequence[QueryParameter]
    | Mapping[str, QueryParameter]
)
"""A value to give a query: an integer has up to 256 bits, and a ``Mapping``
is a record.
"""


class _Tag(IntEnum):
    """The tag each type lies as."""

    NULL = 0
    BOOL = 1
    INT8 = 2
    INT16 = 3
    INT32 = 4
    INT64 = 5
    INT128 = 6
    INT256 = 7
    UINT8 = 8
    UINT16 = 9
    UINT32 = 10
    UINT64 = 11
    UINT128 = 12
    UINT256 = 13
    FLOAT16 = 14
    FLOAT32 = 15
    FLOAT64 = 16
    DECIMAL = 17
    TEXT = 18
    BYTES = 19
    DATE = 20
    TIME = 21
    LOCAL_TIME = 22
    DATETIME = 23
    LOCAL_DATETIME = 24
    ZONED_DATETIME = 25
    ZONED_TIME = 26
    DURATION = 27
    LIST = 28
    RECORD = 30


_FLOAT = Struct("<d")

_NUMBERS = {
    _Tag.INT8: Struct("<b"),
    _Tag.INT16: Struct("<h"),
    _Tag.INT32: Struct("<i"),
    _Tag.INT64: Struct("<q"),
    _Tag.UINT8: Struct("<B"),
    _Tag.UINT16: Struct("<H"),
    _Tag.UINT32: Struct("<I"),
    _Tag.UINT64: Struct("<Q"),
    _Tag.FLOAT16: Struct("<e"),
    _Tag.FLOAT32: Struct("<f"),
    _Tag.FLOAT64: _FLOAT,
}

_WIDE = {
    _Tag.INT64: (8, True),
    _Tag.UINT64: (8, False),
    _Tag.INT128: (16, True),
    _Tag.UINT128: (16, False),
    _Tag.INT256: (32, True),
    _Tag.UINT256: (32, False),
}
"""The integers a parameter may lie as, the narrower first: how many bytes
each has, and whether it has a sign.
"""

_TEMPORAL: dict[type[Any], tuple[_Tag, Struct]] = {
    temporal.Date: (_Tag.DATE, Struct("<i")),
    temporal.Time: (_Tag.TIME, Struct("<Q")),
    temporal.LocalTime: (_Tag.LOCAL_TIME, Struct("<Q")),
    temporal.DateTime: (_Tag.DATETIME, Struct("<qI")),
    temporal.LocalDateTime: (_Tag.LOCAL_DATETIME, Struct("<qI")),
    temporal.ZonedDateTime: (_Tag.ZONED_DATETIME, Struct("<qIi")),
    temporal.ZonedTime: (_Tag.ZONED_TIME, Struct("<Qi")),
    temporal.Duration: (_Tag.DURATION, Struct("<iq")),
}
"""How the fields of each date and time lie, in their order."""

_DECIMAL = Struct("<I12s")
_NEGATIVE = 1 << 31
_SCALE_SHIFT = 16
_MOST_SCALE = 28


def encode_value(value: QueryParameter) -> bytes:
    """``value``, after its tag."""
    match value:
        case None:
            return BYTE.pack(_Tag.NULL)
        case bool():
            return bytes((_Tag.BOOL, value))
        case int():
            return _encode_integer(value)
        case float():
            return BYTE.pack(_Tag.FLOAT64) + _FLOAT.pack(value)
        case str():
            return BYTE.pack(_Tag.TEXT) + sized(value.encode())
        case bytes() | bytearray() | memoryview():
            return BYTE.pack(_Tag.BYTES) + sized(bytes(value))
        case Decimal():
            return _encode_decimal(value)
        case datetime.date() | datetime.time() | datetime.timedelta():
            return _encode_temporal(temporal.of(value))
        case Mapping():
            return encode_record(value)
        case Sequence():
            each = b"".join([encode_value(one) for one in value])
            return _counted(_Tag.LIST, len(value)) + each
        case _:
            return _encode_temporal(value)


def encode_record(fields: Mapping[str, QueryParameter]) -> bytes:
    """A record of ``fields``."""
    each = [
        sized(name.encode()) + encode_value(value) for name, value in fields.items()
    ]
    return _counted(_Tag.RECORD, len(each)) + b"".join(each)


def _counted(tag: _Tag, count: int) -> bytes:
    return BYTE.pack(tag) + UNSIGNED.pack(count)


def _encode_integer(value: int) -> bytes:
    for tag, (size, signed) in _WIDE.items():
        try:
            return BYTE.pack(tag) + value.to_bytes(size, "little", signed=signed)
        except OverflowError:
            continue
    raise OverflowError(f"{value} does not fit in 256 bits")


def _encode_decimal(value: Decimal) -> bytes:
    sign, digits, exponent = value.as_tuple()
    if not isinstance(exponent, int):
        raise ValueError(f"{value} is no decimal a query knows")
    scale = max(-exponent, 0)
    units = int("".join(map(str, digits))) * 10 ** max(exponent, 0)
    if scale > _MOST_SCALE:
        raise OverflowError(f"{value} has more than {_MOST_SCALE} decimals")
    flags = scale << _SCALE_SHIFT | sign * _NEGATIVE
    return BYTE.pack(_Tag.DECIMAL) + _DECIMAL.pack(flags, units.to_bytes(12, "little"))


def _encode_temporal(value: object) -> bytes:
    kind = _TEMPORAL.get(type(value))
    if kind is None:
        raise TypeError(f"a query takes no {type(value).__name__}")
    tag, layout = kind
    try:
        return BYTE.pack(tag) + layout.pack(*astuple(cast("Any", value)))
    except struct.error as error:
        raise OverflowError(f"{value} is out of range") from error


def decode_value(read: Reader) -> QueryValue:
    """The value ``read`` is at."""
    tag = read.one(BYTE)
    decode = _DECODE.get(tag)
    if decode is None:
        raise InternalError(f"a value of a type unknown here, {tag}")
    return decode(read)


def _decode_decimal(read: Reader) -> Decimal:
    flags, units = read.all(_DECIMAL)
    digits = (*map(int, str(int.from_bytes(units, "little"))),)
    scale = (flags & ~_NEGATIVE) >> _SCALE_SHIFT
    # Unlike arithmetic, this rounds nothing, whatever the context.
    return Decimal((flags >> 31, digits, -scale))


def _decode_record(read: Reader) -> dict[str, QueryValue]:
    count = read.one(UNSIGNED)
    return {read.text(): decode_value(read) for _ in range(count)}


def _decode_wide(size: int, *, signed: bool) -> Callable[[Reader], int]:
    return lambda read: int.from_bytes(read.raw(size), "little", signed=signed)


def _decode_number(layout: Struct) -> Callable[[Reader], int | float]:
    return lambda read: read.one(layout)


def _decode_temporal(kind: type[Any], layout: Struct) -> Callable[[Reader], Temporal]:
    return lambda read: kind(*read.all(layout))


_DECODE: dict[int, Callable[[Reader], QueryValue]] = {
    _Tag.NULL: lambda _: None,
    _Tag.BOOL: lambda read: read.one(BYTE) != 0,
    _Tag.DECIMAL: _decode_decimal,
    _Tag.TEXT: Reader.text,
    _Tag.BYTES: Reader.bytes,
    _Tag.LIST: lambda read: read.many(decode_value),
    _Tag.RECORD: _decode_record,
    **{tag: _decode_wide(size, signed=signed) for tag, (size, signed) in _WIDE.items()},
    **{tag: _decode_number(layout) for tag, layout in _NUMBERS.items()},
    **{
        tag: _decode_temporal(kind, layout) for kind, (tag, layout) in _TEMPORAL.items()
    },
}

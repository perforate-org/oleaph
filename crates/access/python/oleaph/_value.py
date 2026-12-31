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
from ipaddress import (
    IPv4Address,
    IPv4Interface,
    IPv4Network,
    IPv6Address,
    IPv6Interface,
    IPv6Network,
    ip_interface,
    ip_network,
)
from struct import Struct
from typing import Any, NamedTuple, cast
from uuid import UUID

from . import temporal
from ._frame import BYTE, UNSIGNED, Reader, sized
from ._json import Json, decode_document, encode_document
from .errors import DecodeError
from .temporal import PythonTemporal, Temporal

type _Interface = IPv4Interface | IPv6Interface
type _Network = IPv4Network | IPv6Network

type QueryValue = (
    None
    | bool
    | int
    | float
    | str
    | bytes
    | Decimal
    | UUID
    | _Interface
    | _Network
    | Temporal
    | list[QueryValue]
    | dict[str, QueryValue]
)
"""A value in the result of a query: a list, or a record as a ``dict``, holds more.
A JSON document is what ``json.loads`` makes of it, and an ``INET`` an interface
of ``ipaddress``, which has a network.
"""

type QueryParameter = (
    None
    | bool
    | int
    | float
    | str
    | bytes
    | Decimal
    | UUID
    | IPv4Address
    | IPv6Address
    | _Network
    | Json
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
    FAR_DATETIME = 23
    FAR_LOCAL_DATETIME = 24
    FAR_ZONED_DATETIME = 25
    ZONED_TIME = 26
    DURATION = 27
    LIST = 28
    RECORD = 30
    DATETIME = 35
    LOCAL_DATETIME = 36
    ZONED_DATETIME = 37
    UUID = 38
    JSON = 39
    INET = 40
    CIDR = 41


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
    temporal.ZonedTime: (_Tag.ZONED_TIME, Struct("<Qi")),
    temporal.Duration: (_Tag.DURATION, Struct("<iq")),
}
"""How the fields of each date and time but a datetime lie, in their order."""


_NANOS = 1_000_000_000
_REACH = 1 << 63


class _Datetime(NamedTuple):
    """How a datetime of one type lies: its nanoseconds since 1970 in 8 bytes,
    ``near``, or, where those do not reach, its seconds and nanoseconds in 12,
    ``far``; then the fields past those two.
    """

    near: tuple[_Tag, Struct]
    far: tuple[_Tag, Struct]

    def encode(self, seconds: int, nanos: int, *rest: int) -> bytes:
        """The one of the two that a shard takes: ``near`` where it reaches."""
        if not 0 <= nanos < _NANOS:
            raise OverflowError(f"{nanos} nanoseconds are not less than a second")
        whole = seconds * _NANOS + nanos
        if -_REACH <= whole < _REACH:
            tag, layout = self.near
            return BYTE.pack(tag) + layout.pack(whole, *rest)
        tag, layout = self.far
        return BYTE.pack(tag) + layout.pack(seconds, nanos, *rest)

    def decode_near(self, read: Reader) -> tuple[int, ...]:
        whole, *rest = read.all(self.near[1])
        return (*divmod(whole, _NANOS), *rest)

    def decode_far(self, read: Reader) -> tuple[int, ...]:
        return read.all(self.far[1])


_DATETIMES: dict[type[Any], _Datetime] = {
    temporal.DateTime: _Datetime(
        (_Tag.DATETIME, Struct("<q")), (_Tag.FAR_DATETIME, Struct("<qI"))
    ),
    temporal.LocalDateTime: _Datetime(
        (_Tag.LOCAL_DATETIME, Struct("<q")), (_Tag.FAR_LOCAL_DATETIME, Struct("<qI"))
    ),
    temporal.ZonedDateTime: _Datetime(
        (_Tag.ZONED_DATETIME, Struct("<qi")), (_Tag.FAR_ZONED_DATETIME, Struct("<qIi"))
    ),
}

_NEGATIVE = 1 << 7
"""The bit of a decimal's first byte that says it is negative."""
_SCALE_NEXT = 7
"""What the last three bits say when the scale is in the next byte."""
_MOST_DIGITS = 38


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
        case (
            UUID()
            | Json()
            | IPv4Address()
            | IPv6Address()
            | IPv4Network()
            | IPv6Network()
        ):
            return _encode_whole(value)
        case datetime.date() | datetime.time() | datetime.timedelta():
            return _encode_temporal(temporal.of(value))
        case Mapping():
            return encode_record(value)
        case Sequence():
            each = b"".join([encode_value(one) for one in value])
            return _counted(_Tag.LIST, len(value)) + each
        case _:
            return _encode_temporal(value)


def _encode_whole(
    value: UUID | Json | IPv4Address | IPv6Address | _Network,
) -> bytes:
    if isinstance(value, UUID):
        return BYTE.pack(_Tag.UUID) + value.bytes
    if isinstance(value, Json):
        return BYTE.pack(_Tag.JSON) + sized(encode_document(value))
    return _encode_block(value)


def _encode_block(value: IPv4Address | IPv6Address | _Network) -> bytes:
    if isinstance(value, IPv4Network | IPv6Network):
        address, bits, tag = value.network_address, value.prefixlen, _Tag.CIDR
    else:
        address, bits, tag = value, ip_interface(value).network.prefixlen, _Tag.INET
    if isinstance(address, IPv6Address) and address.scope_id is not None:
        raise ValueError(f"{value} is of one machine, and a query knows no such")
    return bytes((tag, bits, value.version)) + address.packed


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
    """A byte of its sign, of how many bytes its units take less one, and of
    its scale if that is below 7, which is in a byte of its own otherwise;
    then the units, the lowest byte first. Each number lies one way only,
    without zeros at the end.
    """
    sign, digits, exponent = value.as_tuple()
    if not isinstance(exponent, int):
        raise ValueError(f"{value} is no decimal a query knows")
    written = "".join(map(str, digits)).lstrip("0")
    kept = written.rstrip("0")
    # Where the last digit that is no zero stands, from the point.
    exponent += len(written) - len(kept)
    scale = max(-exponent, 0) if kept else 0
    if scale > _MOST_DIGITS or len(kept) + max(exponent, 0) > _MOST_DIGITS:
        raise OverflowError(f"{value} has more than {_MOST_DIGITS} digits")
    units = int(kept or 0) * 10 ** (max(exponent, 0) if kept else 0)
    length = max((units.bit_length() + 7) // 8, 1)
    head = (_NEGATIVE if sign and units else 0) | length - 1 << 3
    near = (scale,) if scale >= _SCALE_NEXT else ()
    laid = bytes((_Tag.DECIMAL, head | min(scale, _SCALE_NEXT), *near))
    return laid + units.to_bytes(length, "little")


def _encode_temporal(value: object) -> bytes:
    encode = _ENCODE_TEMPORAL.get(type(value))
    if encode is None:
        raise TypeError(f"a query takes no {type(value).__name__}")
    try:
        return encode(*astuple(cast("Any", value)))
    except struct.error as error:
        raise OverflowError(f"{value} is out of range") from error


def _encoder(tag: _Tag, layout: Struct) -> Callable[..., bytes]:
    return lambda *fields: BYTE.pack(tag) + layout.pack(*fields)


_ENCODE_TEMPORAL: dict[type[Any], Callable[..., bytes]] = {
    **{kind: _encoder(tag, layout) for kind, (tag, layout) in _TEMPORAL.items()},
    **{kind: lies.encode for kind, lies in _DATETIMES.items()},
}


def decode_value(read: Reader) -> QueryValue:
    """The value ``read`` is at."""
    tag = read.one(BYTE)
    decode = _DECODE.get(tag)
    if decode is None:
        raise DecodeError(f"a value of a type unknown here, {tag}")
    return decode(read)


def _decode_decimal(read: Reader) -> Decimal:
    head = read.one(BYTE)
    scale = head & _SCALE_NEXT
    if scale == _SCALE_NEXT:
        scale = read.one(BYTE)
    units = int.from_bytes(read.raw((head >> 3 & 0xF) + 1), "little")
    digits = (*map(int, str(units)),)
    # Unlike arithmetic, this rounds nothing, whatever the context.
    return Decimal((head >> 7, digits, -scale))


def padded(value: QueryValue, scale: int) -> QueryValue:
    """``value``, if it is a decimal, with at least ``scale`` digits after the
    point: 2.5 as 2.50, as a column that is declared so shows it.
    """
    if not isinstance(value, Decimal):
        return value
    sign, digits, exponent = value.as_tuple()
    more = scale + exponent if isinstance(exponent, int) else 0
    # Unlike ``quantize``, this has room for every digit, whatever the context.
    return Decimal((sign, digits + (0,) * more, -scale)) if more > 0 else value


_LENGTHS = {4: 4, 6: 16}
"""How many bytes an address of each version has."""


def _decode_block(read: Reader) -> tuple[bytes, int]:
    """An address, and how many of its bits name its network."""
    bits, version = read.raw(2)
    return bytes(read.raw(_LENGTHS[version])), bits


def _decode_record(read: Reader) -> dict[str, QueryValue]:
    count = read.one(UNSIGNED)
    return {read.text(): decode_value(read) for _ in range(count)}


def _decode_wide(size: int, *, signed: bool) -> Callable[[Reader], int]:
    return lambda read: int.from_bytes(read.raw(size), "little", signed=signed)


def _decode_number(layout: Struct) -> Callable[[Reader], int | float]:
    return lambda read: read.one(layout)


def _decode_temporal(kind: type[Any], layout: Struct) -> Callable[[Reader], Temporal]:
    return lambda read: kind(*read.all(layout))


def _decode_datetime(
    kind: type[Any], fields: Callable[[Reader], tuple[int, ...]]
) -> Callable[[Reader], Temporal]:
    return lambda read: kind(*fields(read))


_DECODE: dict[int, Callable[[Reader], QueryValue]] = {
    _Tag.NULL: lambda _: None,
    _Tag.BOOL: lambda read: read.one(BYTE) != 0,
    _Tag.DECIMAL: _decode_decimal,
    _Tag.TEXT: Reader.text,
    _Tag.BYTES: Reader.bytes,
    _Tag.UUID: lambda read: UUID(bytes=read.raw(16)),
    _Tag.INET: lambda read: ip_interface(_decode_block(read)),
    _Tag.CIDR: lambda read: ip_network(_decode_block(read)),
    _Tag.JSON: lambda read: cast("QueryValue", decode_document(read)),
    _Tag.LIST: lambda read: read.many(decode_value),
    _Tag.RECORD: _decode_record,
    **{tag: _decode_wide(size, signed=signed) for tag, (size, signed) in _WIDE.items()},
    **{tag: _decode_number(layout) for tag, layout in _NUMBERS.items()},
    **{
        tag: _decode_temporal(kind, layout) for kind, (tag, layout) in _TEMPORAL.items()
    },
    **{
        lies.near[0]: _decode_datetime(kind, lies.decode_near)
        for kind, lies in _DATETIMES.items()
    },
    **{
        lies.far[0]: _decode_datetime(kind, lies.decode_far)
        for kind, lies in _DATETIMES.items()
    },
}

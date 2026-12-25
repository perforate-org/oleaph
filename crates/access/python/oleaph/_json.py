"""JSON documents, and how they lie as bytes."""

import json
import math
from collections.abc import Callable
from decimal import Decimal
from enum import IntEnum
from typing import cast

from ._frame import BYTE, Reader
from .errors import DecodeError

type JsonValue = (
    None | bool | int | float | str | list[JsonValue] | dict[str, JsonValue]
)
"""What a document or a part of one is, as ``json.loads`` has it."""


class Json:
    """A JSON document to give a query as a parameter: ``Json({"tags": ["a"]})``.

    A query answers one as the value itself. A column of the type ``json``
    takes a ``dict`` or a ``list`` as it is; a ``str`` alone is read as the
    text of a document, so ``Json("a")`` is how to give it the string.
    """

    __slots__ = ("value",)

    value: JsonValue
    """What ``json.dumps`` keeps of the value that it was made of."""

    def __init__(self, value: object) -> None:
        self.value = json.loads(json.dumps(value, allow_nan=False))

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Json) and encode_document(self) == encode_document(
            other
        )

    def __hash__(self) -> int:
        return hash(encode_document(self))

    def __repr__(self) -> str:
        return f"Json({self.value!r})"


class _Kind(IntEnum):
    """What the lower half of the first byte of a value says that it is."""

    NULL = 0
    FALSE = 1
    TRUE = 2
    INTEGER = 3
    DECIMAL = 4
    TEXT = 5
    ARRAY = 6
    OBJECT = 7


_SHORT = 11
"""The most bytes whose number fits in the upper half of that byte."""

_WIDTHS = (1, 2, 4)
"""How many bytes that number has where it does not, the fewest first."""

_INTEGERS = range(-(1 << 63), 1 << 63)
"""The integers that lie as one, and not as their digits."""

_PLAIN = range(1, 22)
"""Where the point may be, after so many digits, for a number of 1 or more to
be written without an exponent.
"""

_SMALL = range(-5, 1)
"""The same for a number below 1: at most five zeros follow its point."""


def encode_document(document: Json) -> bytes:
    """``document`` as ``leaph_gql``'s ``Json`` keeps it: equal ones lie alike."""
    return _encode(document.value)


def _encode(value: JsonValue) -> bytes:
    match value:
        case None:
            return _laid(_Kind.NULL, b"")
        case bool():
            return _laid(_Kind.TRUE if value else _Kind.FALSE, b"")
        case int():
            return _encode_number(Decimal(value))
        case float():
            # The fewest digits that say which float it is.
            return _encode_number(Decimal(repr(value)))
        case str():
            return _laid(_Kind.TEXT, value.encode())
        case list():
            return _laid(_Kind.ARRAY, b"".join(map(_encode, value)))
        case dict():
            fields = [(_encode(key), _encode(each)) for key, each in value.items()]
            fields.sort(key=lambda field: (len(field[0]), field[0]))
            return _laid(_Kind.OBJECT, b"".join(key + each for key, each in fields))


def _encode_number(value: Decimal) -> bytes:
    """An integer of 64 bits in as few bytes as it fits, or the digits of another."""
    if value == value.to_integral_value() and int(value) in _INTEGERS:
        whole = int(value)
        size = (
            0
            if whole == 0
            else ((whole if whole > 0 else ~whole).bit_length() // 8) + 1
        )
        return _laid(_Kind.INTEGER, whole.to_bytes(size, "little", signed=True))
    return _laid(_Kind.DECIMAL, _spelt(value).encode())


def _spelt(value: Decimal) -> str:
    """A number but zero as JavaScript writes it."""
    negative, held, exponent = value.as_tuple()
    sign = "-" if negative else ""
    every = "".join(map(str, held))
    digits = every.rstrip("0")
    point = len(every) + cast("int", exponent)
    if point in _PLAIN:
        fraction = digits[point:]
        whole = digits[:point].ljust(point, "0")
        return f"{sign}{whole}.{fraction}" if fraction else sign + whole
    if point in _SMALL:
        return f"{sign}0.{'0' * -point}{digits}"
    fraction = f".{digits[1:]}" if digits[1:] else ""
    return f"{sign}{digits[0]}{fraction}e{point - 1:+}"


def _laid(kind: _Kind, rest: bytes) -> bytes:
    """A value of ``kind``: the byte that says so, how long ``rest`` is, and it."""
    length = len(rest)
    if length <= _SHORT:
        return BYTE.pack(kind | length << 4) + rest
    for half, width in enumerate(_WIDTHS, _SHORT + 1):
        if length < 1 << 8 * width:
            head = BYTE.pack(kind | half << 4)
            return head + length.to_bytes(width, "little") + rest
    raise OverflowError("a JSON document is too long")


def decode_document(read: Reader) -> JsonValue:
    """The document that ``read`` is at."""
    value, _ = _decode(memoryview(read.bytes()))
    return value


def _decode(data: memoryview) -> tuple[JsonValue, memoryview]:
    """The value at the start of ``data``, and what follows it."""
    head, data = _taken(data, 1)
    length = head[0] >> 4
    if length > _SHORT:
        bytes_of_length, data = _taken(data, 1 << (length - _SHORT - 1))
        length = int.from_bytes(bytes_of_length, "little")
    rest, data = _taken(data, length)
    decode = _DECODE.get(head[0] & 0xF)
    if decode is None:
        raise DecodeError("a JSON value of a kind unknown here")
    return decode(rest), data


def _taken(data: memoryview, size: int) -> tuple[memoryview, memoryview]:
    if len(data) < size:
        raise DecodeError("a JSON document ends too early")
    return data[:size], data[size:]


def _decode_number(data: memoryview) -> int | float:
    """As ``json.loads`` has it, but no digit of an integer is lost."""
    text = bytes(data)
    near: int | float = json.loads(text)
    exact = Decimal(text.decode())
    if isinstance(near, int) or math.isinf(near) or exact == Decimal(repr(near)):
        return near
    return int(exact) if _is_whole(exact) else near


def _is_whole(value: Decimal) -> bool:
    _, _, exponent = value.as_tuple()
    return cast("int", exponent) >= 0


def _decode_each(data: memoryview) -> list[JsonValue]:
    each: list[JsonValue] = []
    while data:
        value, data = _decode(data)
        each.append(value)
    return each


def _decode_object(data: memoryview) -> dict[str, JsonValue]:
    each = _decode_each(data)
    return dict(zip(cast("list[str]", each[::2]), each[1::2], strict=True))


_DECODE: dict[int, Callable[[memoryview], JsonValue]] = {
    _Kind.NULL: lambda _: None,
    _Kind.FALSE: lambda _: False,
    _Kind.TRUE: lambda _: True,
    _Kind.INTEGER: lambda data: int.from_bytes(data, "little", signed=True),
    _Kind.DECIMAL: _decode_number,
    _Kind.TEXT: lambda data: str(data, "utf-8"),
    _Kind.ARRAY: _decode_each,
    _Kind.OBJECT: _decode_object,
}

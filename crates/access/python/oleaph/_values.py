"""How typed values lie as bytes: the layout of ``oleaph-data``'s ``Value``.

Integers are decimal text, as Redis keeps them, so a counter's ``add`` reads
them.
"""

from abc import ABC, abstractmethod
from operator import index
from typing import override

from .malformed import Malformed


class Value[T](ABC):
    """A type of value: how its values lie as bytes."""

    @abstractmethod
    def encode(self, value: T) -> bytes:
        """The bytes of ``value``."""

    @abstractmethod
    def decode(self, data: bytes) -> T:
        """The value ``data`` holds."""


class _Bytes(Value[bytes]):
    @override
    def encode(self, value: bytes) -> bytes:
        return bytes(memoryview(value))

    @override
    def decode(self, data: bytes) -> bytes:
        return data


class _Text(Value[str]):
    @override
    def encode(self, value: str) -> bytes:
        return value.encode()

    @override
    def decode(self, data: bytes) -> str:
        try:
            return data.decode()
        except UnicodeDecodeError as error:
            raise Malformed("not UTF-8") from error


class _Bool(Value[bool]):
    @override
    def encode(self, value: bool) -> bytes:
        return b"1" if value else b"0"

    @override
    def decode(self, data: bytes) -> bool:
        if data not in (b"0", b"1"):
            raise Malformed("neither true nor false")
        return data == b"1"


class _Decimal(Value[int]):
    """An integer in decimal, one of ``holds``."""

    def __init__(self, holds: range) -> None:
        self._holds = holds

    @override
    def encode(self, value: int) -> bytes:
        if index(value) not in self._holds:
            raise OverflowError(f"{value} does not fit in 64 bits")
        return b"%d" % value

    @override
    def decode(self, data: bytes) -> int:
        try:
            value = int(data)
        except ValueError as error:
            raise Malformed("not an integer") from error
        # `int` takes more than one spelling, as " 1" and "+1".
        if value not in self._holds or b"%d" % value != data:
            raise Malformed("not an integer")
        return value


class Counter(_Decimal):
    """A value an ``add`` may count with."""


bytes_: Value[bytes] = _Bytes()
"""Bytes, as they are."""

text: Value[str] = _Text()
"""Text, as UTF-8."""

bool_: Value[bool] = _Bool()
"""A truth, as ``1`` or ``0``."""

i64: Counter = Counter(range(-(1 << 63), 1 << 63))
"""A signed integer of 64 bits: the value a counter holds."""

u64: Value[int] = _Decimal(range(1 << 64))
"""An unsigned integer of 64 bits."""

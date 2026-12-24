"""How typed values lie as bytes: the layout of ``oleaph-data``'s ``Value``.

Integers are decimal text, as Redis keeps them, so a counter's ``add`` reads
them.
"""

import json
from abc import ABC, abstractmethod
from operator import index
from typing import Any, override

from .errors import DecodeError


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
            raise DecodeError("not UTF-8") from error


class _Bool(Value[bool]):
    @override
    def encode(self, value: bool) -> bytes:
        return b"1" if value else b"0"

    @override
    def decode(self, data: bytes) -> bool:
        if data not in (b"0", b"1"):
            raise DecodeError("neither true nor false")
        return data == b"1"


class Integer(Value[int]):
    """The integers of ``holds`` in decimal, which a shard can add to."""

    def __init__(self, holds: range) -> None:
        self.holds = holds

    @override
    def encode(self, value: int) -> bytes:
        if index(value) not in self.holds:
            least, most = self.holds[0], self.holds[-1]
            raise OverflowError(f"{value} is not from {least} to {most}")
        return b"%d" % value

    @override
    def decode(self, data: bytes) -> int:
        try:
            value = int(data)
        except ValueError as error:
            raise DecodeError("not an integer") from error
        # `int` takes more than one spelling, as " 1" and "+1".
        if value not in self.holds or b"%d" % value != data:
            raise DecodeError("not an integer")
        return value


class _Json(Value[Any]):
    @override
    def encode(self, value: Any) -> bytes:
        said = json.dumps(
            value, ensure_ascii=False, allow_nan=False, separators=(",", ":")
        )
        return said.encode()

    @override
    def decode(self, data: bytes) -> Any:
        try:
            return json.loads(data.decode(), parse_constant=_no_number)
        except ValueError as error:
            raise DecodeError("not JSON") from error


def _no_number(said: str) -> None:
    """``NaN`` and the infinities, which only Python takes for JSON."""
    raise ValueError(f"{said} is not JSON")


bytes_ = _Bytes()
text = _Text()
bool_ = _Bool()
json_ = _Json()

"""How typed keys lie as bytes: the layout of ``oleaph-data``'s ``KeyPart``.

A Rust or a TypeScript program and a Python one read each other's keys. Every
part keeps its order as bytes and ends itself, so a tuple of parts sorts as
its parts do, one after another.
"""

from abc import ABC, abstractmethod
from typing import Any, overload, override

from . import nodes
from ._integer import Width
from .malformed import Malformed
from .nodes import NodeId

_ZERO = b"\x00"
_ESCAPED_ZERO = b"\x00\xff"
_END = b"\x00\x01"


class Key[T](ABC):
    """A type of key: how its values lie as bytes."""

    @abstractmethod
    def encode(self, value: T) -> bytes:
        """The bytes of ``value``."""

    @abstractmethod
    def decode(self, data: bytes) -> T:
        """The value ``data`` holds, all of it."""


class KeyPart[T](Key[T]):
    """A type of key that ends itself, so it may be part of a tuple."""

    @abstractmethod
    def read(self, data: bytes, at: int) -> tuple[T, int]:
        """The value that starts at ``at``, and where what follows it starts."""

    @override
    def decode(self, data: bytes) -> T:
        value, end = self.read(data, 0)
        if end != len(data):
            raise Malformed("more follows the key")
        return value


def _take(data: bytes, at: int, size: int) -> tuple[bytes, int]:
    end = at + size
    if end > len(data):
        raise Malformed("the key is cut short")
    return data[at:end], end


class _Integer(KeyPart[int]):
    def __init__(self, width: Width) -> None:
        self._width = width

    @override
    def encode(self, value: int) -> bytes:
        return self._width.sorted(value)

    @override
    def read(self, data: bytes, at: int) -> tuple[int, int]:
        taken, end = _take(data, at, self._width.size)
        return self._width.unsorted(taken), end


class _Bytes(KeyPart[bytes]):
    @override
    def encode(self, value: bytes) -> bytes:
        return escaped(value)

    @override
    def read(self, data: bytes, at: int) -> tuple[bytes, int]:
        end = at
        while (end := data.find(_ZERO, end)) >= 0:
            mark = data[end : end + 2]
            if mark == _END:
                return data[at:end].replace(_ESCAPED_ZERO, _ZERO), end + 2
            if mark != _ESCAPED_ZERO:
                raise Malformed("a zero is not escaped")
            end += 2
        raise Malformed("the key is cut short")


class _Text(KeyPart[str]):
    @override
    def encode(self, value: str) -> bytes:
        return escaped(value.encode())

    @override
    def read(self, data: bytes, at: int) -> tuple[str, int]:
        taken, end = bytes_.read(data, at)
        try:
            return taken.decode(), end
        except UnicodeDecodeError as error:
            raise Malformed("not UTF-8") from error


class _Bool(KeyPart[bool]):
    @override
    def encode(self, value: bool) -> bytes:
        return b"\x01" if value else b"\x00"

    @override
    def read(self, data: bytes, at: int) -> tuple[bool, int]:
        taken, end = _take(data, at, 1)
        if taken > b"\x01":
            raise Malformed("neither true nor false")
        return taken == b"\x01", end


class _Node(KeyPart[NodeId]):
    """A node: two zero bytes, which a later format may give meaning, then
    its partition and its number there.
    """

    @override
    def encode(self, value: NodeId) -> bytes:
        return nodes.at(nodes.partition(value), nodes.index(value)).to_bytes(8, "big")

    @override
    def read(self, data: bytes, at: int) -> tuple[NodeId, int]:
        taken, end = _take(data, at, 8)
        if not taken.startswith(b"\x00\x00"):
            raise Malformed("not a node")
        return NodeId(int.from_bytes(taken, "big")), end


class _Tuple(KeyPart[tuple[Any, ...]]):
    def __init__(self, parts: tuple[KeyPart[Any], ...]) -> None:
        self._parts = parts

    @override
    def encode(self, value: tuple[Any, ...]) -> bytes:
        each = zip(self._parts, value, strict=True)
        return b"".join([part.encode(one) for part, one in each])

    @override
    def read(self, data: bytes, at: int) -> tuple[tuple[Any, ...], int]:
        values: list[Any] = []
        for part in self._parts:
            value, at = part.read(data, at)
            values.append(value)
        return (*values,), at


class _Raw(Key[bytes]):
    @override
    def encode(self, value: bytes) -> bytes:
        return bytes(memoryview(value))

    @override
    def decode(self, data: bytes) -> bytes:
        return data


def escaped(data: bytes) -> bytes:
    """``data`` with each zero escaped, and ended."""
    return data.replace(_ZERO, _ESCAPED_ZERO) + _END


u8: KeyPart[int] = _Integer(Width.unsigned(1))
u16: KeyPart[int] = _Integer(Width.unsigned(2))
u32: KeyPart[int] = _Integer(Width.unsigned(4))
u64: KeyPart[int] = _Integer(Width.unsigned(8))
u128: KeyPart[int] = _Integer(Width.unsigned(16))
i8: KeyPart[int] = _Integer(Width.signed(1))
i16: KeyPart[int] = _Integer(Width.signed(2))
i32: KeyPart[int] = _Integer(Width.signed(4))
i64: KeyPart[int] = _Integer(Width.signed(8))
i128: KeyPart[int] = _Integer(Width.signed(16))

text: KeyPart[str] = _Text()
"""Text, as UTF-8."""

bytes_: KeyPart[bytes] = _Bytes()

bool_: KeyPart[bool] = _Bool()
"""A truth: false before true."""

node: KeyPart[NodeId] = _Node()

raw: Key[bytes] = _Raw()
"""Bytes as they are, unescaped: a key of its own, never part of a tuple."""


@overload
def tuple_[A, B](a: KeyPart[A], b: KeyPart[B], /) -> KeyPart[tuple[A, B]]: ...
@overload
def tuple_[A, B, C](
    a: KeyPart[A], b: KeyPart[B], c: KeyPart[C], /
) -> KeyPart[tuple[A, B, C]]: ...
@overload
def tuple_[A, B, C, D](
    a: KeyPart[A], b: KeyPart[B], c: KeyPart[C], d: KeyPart[D], /
) -> KeyPart[tuple[A, B, C, D]]: ...
def tuple_(*parts: KeyPart[Any]) -> KeyPart[Any]:
    """The values of two to four ``parts``, one after another."""
    return _Tuple(parts)

"""How typed keys lie as bytes: the layout of ``oleaph-data``'s ``KeyPart``.

A Rust or a TypeScript program and a Python one read each other's keys. Every
part keeps its order as bytes and ends itself, so a tuple of parts sorts as
its parts do, one after another.
"""

from abc import ABC, abstractmethod
from typing import Any, override

from . import nodes
from ._integer import Width
from .errors import DecodeError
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

    @abstractmethod
    def encode_start(self, start: Any) -> bytes:
        """What the bytes of each value that starts with ``start`` start with."""


class KeyPart[T](Key[T]):
    """A type of key that ends itself, so it may be part of a tuple."""

    @abstractmethod
    def read(self, data: bytes, at: int) -> tuple[T, int]:
        """The value that starts at ``at``, and where what follows it starts."""

    @override
    def decode(self, data: bytes) -> T:
        value, end = self.read(data, 0)
        if end != len(data):
            raise DecodeError("more follows the key")
        return value

    @override
    def encode_start(self, start: T) -> bytes:
        return self.encode(start)


def _take(data: bytes, at: int, size: int) -> tuple[bytes, int]:
    end = at + size
    if end > len(data):
        raise DecodeError("the key is cut short")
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
                raise DecodeError("a zero is not escaped")
            end += 2
        raise DecodeError("the key is cut short")

    @override
    def encode_start(self, start: bytes) -> bytes:
        return escaped(start)[: -len(_END)]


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
            raise DecodeError("not UTF-8") from error

    @override
    def encode_start(self, start: str) -> bytes:
        return bytes_.encode_start(start.encode())


class _Bool(KeyPart[bool]):
    @override
    def encode(self, value: bool) -> bytes:
        return b"\x01" if value else b"\x00"

    @override
    def read(self, data: bytes, at: int) -> tuple[bool, int]:
        taken, end = _take(data, at, 1)
        if taken > b"\x01":
            raise DecodeError("neither true nor false")
        return taken == b"\x01", end


class _Node(KeyPart[NodeId]):
    """A node: zero bits, which a later format may give meaning, then its
    partition and its number there.
    """

    @override
    def encode(self, value: NodeId) -> bytes:
        return _node(value).to_bytes(8, "big")

    @override
    def read(self, data: bytes, at: int) -> tuple[NodeId, int]:
        taken, end = _take(data, at, 8)
        try:
            return _node(int.from_bytes(taken, "big")), end
        except ValueError as error:
            raise DecodeError("not a node") from error


def _node(number: int) -> NodeId:
    """The node that ``number`` is, if it is one."""
    node = NodeId(number)
    return nodes.at(nodes.partition(node), nodes.index(node))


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

    @override
    def encode_start(self, start: tuple[Any, ...]) -> bytes:
        """The first parts of a tuple, each a whole one."""
        parts = self._parts[: len(start)]
        return b"".join(
            [part.encode(one) for part, one in zip(parts, start, strict=True)]
        )


class _Raw(Key[bytes]):
    @override
    def encode(self, value: bytes) -> bytes:
        return bytes(memoryview(value))

    @override
    def decode(self, data: bytes) -> bytes:
        return data

    @override
    def encode_start(self, start: bytes) -> bytes:
        return self.encode(start)


def escaped(data: bytes) -> bytes:
    """``data`` with each zero escaped, and ended."""
    return data.replace(_ZERO, _ESCAPED_ZERO) + _END


text = _Text()
bytes_ = _Bytes()
bool_ = _Bool()
node_id = _Node()
raw = _Raw()


def integer(width: Width) -> KeyPart[int]:
    """The integers of ``width``."""
    return _Integer(width)


def tuple_(parts: tuple[KeyPart[Any], ...]) -> KeyPart[Any]:
    """The values of ``parts``, one after another."""
    return _Tuple(parts)

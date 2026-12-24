"""Values of a fixed width, as a graph keeps them at its nodes and edges.

This is the layout of ``lara_graph::Value``. A graph keeps what each is beside
its width, so none is read as another type of the same width.
"""

from abc import ABC, abstractmethod
from enum import Enum
from struct import Struct
from typing import override

from ._integer import Width
from .errors import DecodeError


class Kind(Enum):
    """What values are, whatever their width, by the tag each lies as."""

    RAW = 1
    BOOL = 2
    UNSIGNED = 3
    SIGNED = 4
    FLOAT = 5


class Fixed[T](ABC):
    """A type of value of a fixed width: ``width`` bytes each."""

    def __init__(self, kind: Kind, width: int) -> None:
        self.kind = kind
        self.width = width

    @abstractmethod
    def encode(self, value: T) -> bytes:
        """The bytes an edge carries ``value`` as."""

    @abstractmethod
    def decode(self, data: bytes) -> T:
        """The value an edge carries as ``data``."""

    def encode_sorted(self, value: T) -> bytes:
        """The bytes a node has ``value`` as, which sort as the values do."""
        return self.encode(value)

    def decode_sorted(self, data: bytes) -> T:
        """The value a node has as ``data``."""
        return self.decode(data)


class _Integer(Fixed[int]):
    """Little-endian at an edge; as ``Width.sorted`` lays it at a node."""

    def __init__(self, kind: Kind, width: Width) -> None:
        super().__init__(kind, width.size)
        self._width = width
        self._signed = kind is Kind.SIGNED

    @override
    def encode(self, value: int) -> bytes:
        return value.to_bytes(self.width, "little", signed=self._signed)

    @override
    def decode(self, data: bytes) -> int:
        return int.from_bytes(data, "little", signed=self._signed)

    @override
    def encode_sorted(self, value: int) -> bytes:
        return self._width.sorted(value)

    @override
    def decode_sorted(self, data: bytes) -> int:
        return self._width.unsorted(data)


class _Float(Fixed[float]):
    """Little-endian at an edge.

    At a node the most significant byte is first, with the sign flipped, and
    with it every other bit of a negative number, so that a lesser number has
    lesser bytes.
    """

    def __init__(self, layout: Struct) -> None:
        super().__init__(Kind.FLOAT, layout.size)
        self._layout = layout
        bits = layout.size * 8
        self._sign = 1 << (bits - 1)
        self._all = (1 << bits) - 1

    @override
    def encode(self, value: float) -> bytes:
        return self._layout.pack(value)

    @override
    def decode(self, data: bytes) -> float:
        (value,) = self._layout.unpack(data)
        return value

    @override
    def encode_sorted(self, value: float) -> bytes:
        bits = int.from_bytes(self.encode(value), "little")
        flipped = self._all if bits & self._sign else self._sign
        return (bits ^ flipped).to_bytes(self.width, "big")

    @override
    def decode_sorted(self, data: bytes) -> float:
        bits = int.from_bytes(data, "big")
        flipped = self._sign if bits & self._sign else self._all
        return self.decode((bits ^ flipped).to_bytes(self.width, "little"))


class _Bool(Fixed[bool]):
    def __init__(self) -> None:
        super().__init__(Kind.BOOL, 1)

    @override
    def encode(self, value: bool) -> bytes:
        return b"\x01" if value else b"\x00"

    @override
    def decode(self, data: bytes) -> bool:
        if data > b"\x01":
            raise DecodeError("neither true nor false")
        return data == b"\x01"


class _Raw(Fixed[bytes]):
    def __init__(self, width: int) -> None:
        super().__init__(Kind.RAW, width)

    @override
    def encode(self, value: bytes) -> bytes:
        data = bytes(memoryview(value))
        if len(data) != self.width:
            raise ValueError(f"{len(data)} bytes are not {self.width}")
        return data

    @override
    def decode(self, data: bytes) -> bytes:
        return data


u8: Fixed[int] = _Integer(Kind.UNSIGNED, Width.unsigned(1))
u16: Fixed[int] = _Integer(Kind.UNSIGNED, Width.unsigned(2))
u32: Fixed[int] = _Integer(Kind.UNSIGNED, Width.unsigned(4))
u64: Fixed[int] = _Integer(Kind.UNSIGNED, Width.unsigned(8))
u128: Fixed[int] = _Integer(Kind.UNSIGNED, Width.unsigned(16))
i8: Fixed[int] = _Integer(Kind.SIGNED, Width.signed(1))
i16: Fixed[int] = _Integer(Kind.SIGNED, Width.signed(2))
i32: Fixed[int] = _Integer(Kind.SIGNED, Width.signed(4))
i64: Fixed[int] = _Integer(Kind.SIGNED, Width.signed(8))
i128: Fixed[int] = _Integer(Kind.SIGNED, Width.signed(16))

f32: Fixed[float] = _Float(Struct("<f"))
"""A float of 32 bits: a number is rounded to the nearest."""

f64: Fixed[float] = _Float(Struct("<d"))

bool_: Fixed[bool] = _Bool()
"""A truth: false before true."""


def bytes_(width: int) -> Fixed[bytes]:
    """``width`` bytes as they are, from 1 to 32.

    An edge carries 1 to 16, 20, 24, 28 or 32.
    """
    return _Raw(width)

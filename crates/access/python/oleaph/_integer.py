"""Integers of a fixed width as bytes that sort as they do."""

from dataclasses import dataclass
from operator import index


@dataclass(frozen=True, slots=True)
class Width:
    """A width in bytes, and what is added to make its least integer zero."""

    size: int
    offset: int

    @classmethod
    def unsigned(cls, size: int) -> "Width":
        return cls(size, 0)

    @classmethod
    def signed(cls, size: int) -> "Width":
        return cls(size, 1 << (size * 8 - 1))

    @property
    def holds(self) -> range:
        """The integers there are of it."""
        return range(-self.offset, (1 << self.size * 8) - self.offset)

    def sorted(self, value: int) -> bytes:
        """The bytes of ``value``, the most significant first."""
        return (index(value) + self.offset).to_bytes(self.size, "big")

    def unsorted(self, data: bytes) -> int:
        """The integer that :meth:`sorted` laid out as ``data``."""
        return int.from_bytes(data, "big") - self.offset

"""The bytes that cross to the native side and back.

This is the other side of ``driver/src/frame.rs``. One ``bytes`` goes over for
a call and one comes back, whatever it reads or writes. Lengths and integers
are little-endian.
"""

from struct import Struct
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable

BYTE = Struct("<B")
UNSIGNED = Struct("<I")
LONG = Struct("<q")
WIDE = Struct("<Q")
NODE = WIDE

_NONE = 0
"""What says that no value follows."""


def sized(data: bytes) -> bytes:
    """``data`` after its length, as ``oleaph_codec::put_bytes`` lays it."""
    return UNSIGNED.pack(len(data)) + data


class Reader:
    """Reads bytes in the order they were laid out."""

    __slots__ = ("_at", "_frame")

    def __init__(self, frame: bytes | None) -> None:
        self._frame = frame or b""
        self._at = 0

    @property
    def more(self) -> bool:
        """Whether bytes are left."""
        return self._at < len(self._frame)

    def all(self, layout: Struct) -> tuple[Any, ...]:
        """The numbers of ``layout``."""
        at = self._at
        self._at = at + layout.size
        return layout.unpack_from(self._frame, at)

    def one(self, layout: Struct) -> Any:
        """The one number of ``layout``."""
        return self.all(layout)[0]

    def raw(self, size: int) -> bytes:
        """The next ``size`` bytes."""
        start = self._at
        self._at = end = start + size
        return self._frame[start:end]

    def spanned[T](self, one: "Callable[[Reader], T]") -> "tuple[T, bytes]":
        """What ``one`` reads of this, and the bytes that it lay in."""
        start = self._at
        value = one(self)
        return value, self._frame[start : self._at]

    def bytes(self) -> bytes:
        """Bytes after their length."""
        return self.raw(self.one(UNSIGNED))

    def text(self) -> str:
        """Text after its length."""
        return self.bytes().decode()

    def held(self) -> "bytes | None":
        """Bytes, or nothing."""
        return None if self.one(BYTE) == _NONE else self.bytes()

    def many[T](self, one: "Callable[[Reader], T]") -> list[T]:
        """What ``one`` reads, as many times as the frame says."""
        return [one(self) for _ in range(self.one(UNSIGNED))]

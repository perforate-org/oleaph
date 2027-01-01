"""Windows of a map's entries, as ``oleaph_storage::Window`` lies as bytes."""

from collections.abc import Iterator
from struct import Struct
from typing import Any

from ._frame import Reader, sized
from .maps import Map, RangeOptions

_UNBOUNDED = b"\x00"
_BEFORE = b"\x01"
"""What says whether a span has an end."""

_ORDER_AND_LIMITS = Struct("<?QQ")

_UNLIMITED = (1 << 64) - 1


def encode_window[K](map: Map[K, Any], options: RangeOptions[K]) -> bytes | None:
    """What ``options`` ask for of ``map``, or ``None`` when that is nothing."""
    limit = options.get("limit")
    if limit is not None and limit < 0:
        raise ValueError(f"the limit is {limit}, less than zero")
    span = map.span(options)
    if span is None or limit == 0:
        return None
    end = _UNBOUNDED if span.end is None else _BEFORE + sized(span.end)
    most = _UNLIMITED if limit is None else limit
    tail = _ORDER_AND_LIMITS.pack(options.get("reverse", False), most, _UNLIMITED)
    return sized(span.start) + end + tail


def read_value[V](map: Map[Any, V], held: bytes | None) -> V | None:
    """The value of ``map`` that ``held`` is, if it is one."""
    return None if held is None else map.value.decode(held)


def entries[K, V](map: Map[K, V], read: Reader) -> Iterator[tuple[K, V]]:
    """The entries of ``map`` that ``read`` holds."""
    while read.more:
        yield entry(map, read)


def entry[K, V](map: Map[K, V], read: Reader) -> tuple[K, V]:
    """The entry of ``map`` that is next in ``read``."""
    return map.read_key(read.bytes()), map.value.decode(read.bytes())

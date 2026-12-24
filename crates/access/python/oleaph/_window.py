"""Windows of a map's entries, as ``oleaph_storage::Window`` lies as bytes."""

from struct import Struct
from typing import Any

from ._frame import sized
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

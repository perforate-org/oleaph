"""The types of keys, by the names ``oleaph-data`` gives them."""

from ._keys import (
    Key,
    KeyPart,
    i8,
    i16,
    i32,
    i64,
    i128,
    node,
    raw,
    text,
    u8,
    u16,
    u32,
    u64,
    u128,
)
from ._keys import bool_ as bool
from ._keys import bytes_ as bytes
from ._keys import tuple_ as tuple

__all__ = [
    "Key",
    "KeyPart",
    "bool",
    "bytes",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "node",
    "raw",
    "text",
    "tuple",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
]

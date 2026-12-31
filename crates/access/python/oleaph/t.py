"""The types of what maps hold.

Each says how it lies as a key, as a value or as both: a :class:`~oleaph.Map`
takes the ones that lie as it needs. Integers are named by how many bits they
fit in, ``i`` for those with a sign.
"""

import builtins
from dataclasses import dataclass
from typing import Any, overload

from . import _keys, _values
from ._integer import Width
from .nodes import NodeId


@dataclass(frozen=True, kw_only=True)
class KeyType[T]:
    """A type the keys of a map may be of."""

    key: _keys.Key[T]


@dataclass(frozen=True, kw_only=True)
class KeyPartType[T](KeyType[T]):
    """A type that parts of a tuple may be of, as well as keys."""

    key: _keys.KeyPart[T]


@dataclass(frozen=True, kw_only=True)
class ValueType[T]:
    """A type the values of a map may be of."""

    value: _values.Value[T]


@dataclass(frozen=True, kw_only=True)
class DataType[T](KeyPartType[T], ValueType[T]):
    """A type both keys and values may be of."""


def _integer(width: Width) -> DataType[int]:
    return DataType(key=_keys.integer(width), value=_values.Integer(width.holds))


u8 = _integer(Width.unsigned(1))
u16 = _integer(Width.unsigned(2))
u32 = _integer(Width.unsigned(4))
u64 = _integer(Width.unsigned(8))
u128 = _integer(Width.unsigned(16))
i8 = _integer(Width.signed(1))
i16 = _integer(Width.signed(2))
i32 = _integer(Width.signed(4))
i64 = _integer(Width.signed(8))
i128 = _integer(Width.signed(16))

text: DataType[str] = DataType(key=_keys.text, value=_values.text)
"""A ``str``."""


class _Json(ValueType[Any]):
    def __call__[T](self, kind: type[T]) -> ValueType[T]:
        """JSON as a ``kind``, which is checked as it is read and written.

        A dataclass, whose fields are what JSON can say, a ``list`` or a ``dict``
        of them, other dataclasses, or unions; or one of Pydantic's models. A
        field with a default may be missing in what is read.
        """
        return ValueType(value=_values.json_of(kind))


json = _Json(value=_values.json_)
"""What JSON can say, as a value: a ``dict``, a ``list`` and so on.

``json(User)`` is that as a ``User``, and nothing else.
"""

node_id: KeyPartType[NodeId] = KeyPartType(key=_keys.node_id)
"""A node of the space's graph, as a key: what a program keeps about it."""

raw: KeyType[builtins.bytes] = KeyType(key=_keys.raw)
"""``bytes`` as they lie, as a whole key and never part of a tuple."""


@overload
def tuple[A, B](
    a: KeyPartType[A], b: KeyPartType[B], /
) -> KeyPartType[builtins.tuple[A, B]]: ...
@overload
def tuple[A, B, C](
    a: KeyPartType[A], b: KeyPartType[B], c: KeyPartType[C], /
) -> KeyPartType[builtins.tuple[A, B, C]]: ...
@overload
def tuple[A, B, C, D](
    a: KeyPartType[A], b: KeyPartType[B], c: KeyPartType[C], d: KeyPartType[D], /
) -> KeyPartType[builtins.tuple[A, B, C, D]]: ...
def tuple(*parts: KeyPartType[Any]) -> KeyPartType[Any]:
    """A tuple of two to four values as one key.

    It sorts by the first, then the second, and on.
    """
    return KeyPartType(key=_keys.tuple_((*[part.key for part in parts],)))


# Last, since they hide what Python calls so.
bytes: DataType[builtins.bytes] = DataType(key=_keys.bytes_, value=_values.bytes_)
"""``bytes``."""

bool: DataType[builtins.bool] = DataType(key=_keys.bool_, value=_values.bool_)
"""``True`` or ``False``: as keys, ``False`` comes first."""

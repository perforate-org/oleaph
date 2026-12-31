"""Values of a query's result, read as the types a program says they are."""

import keyword
from collections.abc import Callable, Mapping
from dataclasses import fields, is_dataclass
from decimal import Decimal
from functools import lru_cache
from ipaddress import IPv4Interface, IPv4Network, IPv6Interface, IPv6Network
from types import NoneType, UnionType
from typing import (
    Any,
    NewType,
    TypeAliasType,
    Union,
    get_args,
    get_origin,
    get_type_hints,
)
from uuid import UUID

from . import temporal
from .errors import DecodeError

type Read[T] = Callable[[Any], T]
"""Gives a value the type it is expected to have, or fails as ``DecodeError``."""

_NETWORKS = (IPv4Interface, IPv6Interface, IPv4Network, IPv6Network)
_PLAIN = (bool, bytes, str, list, dict, Decimal, UUID, *_NETWORKS, NoneType)
_TEMPORAL = (*get_args(temporal.Temporal.__value__),)
_PYTHON_TEMPORAL = (*get_args(temporal.PythonTemporal.__value__),)


def row_reader[R](row: type[R]) -> Read[R]:
    """What reads a row, or a record, by the names of its fields as a ``row``."""
    if not is_dataclass(row):
        raise TypeError(f"{row!r} is no dataclass")
    return _reader(row)


@lru_cache
def _reader(kind: Any) -> Read[Any]:
    """What reads a value as a ``kind``."""
    if kind is Any or kind is object:
        return lambda value: value
    if isinstance(kind, NewType):
        return _reader(kind.__supertype__)
    if isinstance(kind, TypeAliasType):
        return _reader(kind.__value__)
    generic = _GENERIC.get(get_origin(kind))
    if generic is not None:
        return generic(*get_args(kind))
    if kind in _NUMBERS:
        return _NUMBERS[kind]
    if kind in _PYTHON_TEMPORAL:
        return _python_temporal(kind)
    if kind in _PLAIN or kind in _TEMPORAL:
        return _instance(kind)
    if isinstance(kind, type) and is_dataclass(kind):
        return _record(kind)
    raise TypeError(f"no value of a query is a {kind!r}")


def _mistyped(value: Any, expected: str) -> DecodeError:
    """Says what ``value`` is, not ``value`` itself: it may be long or secret."""
    return DecodeError(f"a {type(value).__name__} is not {expected}")


def _instance(kind: type[Any]) -> Read[Any]:
    def read(value: Any) -> Any:
        if not isinstance(value, kind):
            raise _mistyped(value, f"a {kind.__name__}")
        return value

    return read


def integer(value: Any) -> int:
    if not isinstance(value, int) or isinstance(value, bool):
        raise _mistyped(value, "an int")
    return value


def _float(value: Any) -> float:
    """A float, the one nearest to a decimal, or one that is an integer."""
    if isinstance(value, float | Decimal):
        return float(value)
    try:
        near = float(integer(value))
    except OverflowError as error:
        raise DecodeError("an int is too large for a float") from error
    if near != value:
        raise DecodeError("an int is too large for a float")
    return near


def _python_temporal(kind: type[Any]) -> Read[Any]:
    def read(value: Any) -> Any:
        if not isinstance(value, _TEMPORAL):
            raise _mistyped(value, f"a {kind.__name__}")
        try:
            found = value.to_python()
        except (ValueError, OverflowError) as error:
            raise DecodeError(f"{value} is no {kind.__name__}: {error}") from error
        # A datetime is a date to `isinstance`.
        if type(found) is not kind:
            raise _mistyped(value, f"a {kind.__name__}")
        return found

    return read


def _list(of: Any) -> Read[list[Any]]:
    whole, each = _instance(list), _reader(of)
    return lambda value: [each(one) for one in whole(value)]


def _dict(name: Any, of: Any) -> Read[dict[str, Any]]:
    if name is not str:
        raise TypeError("the fields of a record are named by a str")
    whole, each = _instance(dict), _reader(of)
    return lambda value: {name: each(one) for name, one in whole(value).items()}


def _union(*kinds: Any) -> Read[Any]:
    each = [_reader(kind) for kind in kinds]

    def read(value: Any) -> Any:
        failures: list[str] = []
        for one in each:
            try:
                return one(value)
            except DecodeError as error:
                failures.append(str(error))
        raise DecodeError(", and ".join(failures))

    return read


_GENERIC: dict[Any, Callable[..., Read[Any]]] = {
    list: _list,
    dict: _dict,
    Union: _union,
    UnionType: _union,
}

_NUMBERS: dict[Any, Read[Any]] = {int: integer, float: _float}


def _record(kind: type[Any]) -> Read[Any]:
    hints = get_type_hints(kind)
    named = [
        (each.name, _said(each.name), _reader(hints[each.name]))
        for each in fields(kind)
        if each.init
    ]
    whole = _instance(dict)

    def read(value: Any) -> Any:
        record = whole(value)
        return kind(**{name: _field(record, said, one) for name, said, one in named})

    return read


def _said(name: str) -> str:
    """The column a field called ``name`` holds."""
    bare = name.removesuffix("_")
    return bare if keyword.iskeyword(bare) else name


def _field(record: Mapping[str, Any], name: str, read: Read[Any]) -> Any:
    if name not in record:
        raise DecodeError(f"there is no {name}")
    try:
        return read(record[name])
    except DecodeError as error:
        raise DecodeError(f"{name}: {error}") from error

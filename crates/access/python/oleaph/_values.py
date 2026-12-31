"""How typed values lie as bytes: the layout of ``oleaph-data``'s ``Value``.

Integers are decimal text, as Redis keeps them, so a counter's ``add`` reads
them.
"""

import json
from abc import ABC, abstractmethod
from collections.abc import Callable
from operator import index
from typing import Any, Protocol, Self, override

from ._shape import reader, said_fields
from .errors import DecodeError


class Value[T](ABC):
    """A type of value: how its values lie as bytes."""

    @abstractmethod
    def encode(self, value: T) -> bytes:
        """The bytes of ``value``."""

    @abstractmethod
    def decode(self, data: bytes) -> T:
        """The value ``data`` holds."""


class _Bytes(Value[bytes]):
    @override
    def encode(self, value: bytes) -> bytes:
        return bytes(memoryview(value))

    @override
    def decode(self, data: bytes) -> bytes:
        return data


class _Text(Value[str]):
    @override
    def encode(self, value: str) -> bytes:
        return value.encode()

    @override
    def decode(self, data: bytes) -> str:
        try:
            return data.decode()
        except UnicodeDecodeError as error:
            raise DecodeError("not UTF-8") from error


class _Bool(Value[bool]):
    @override
    def encode(self, value: bool) -> bytes:
        return b"1" if value else b"0"

    @override
    def decode(self, data: bytes) -> bool:
        if data not in (b"0", b"1"):
            raise DecodeError("neither true nor false")
        return data == b"1"


class Integer(Value[int]):
    """The integers of ``holds`` in decimal, which a shard can add to."""

    def __init__(self, holds: range) -> None:
        self.holds = holds

    @override
    def encode(self, value: int) -> bytes:
        if index(value) not in self.holds:
            least, most = self.holds[0], self.holds[-1]
            raise OverflowError(f"{value} is not from {least} to {most}")
        return b"%d" % value

    @override
    def decode(self, data: bytes) -> int:
        try:
            value = int(data)
        except ValueError as error:
            raise DecodeError("not an integer") from error
        # `int` takes more than one spelling, as " 1" and "+1".
        if value not in self.holds or b"%d" % value != data:
            raise DecodeError("not an integer")
        return value


def _to_json(value: Any, default: Callable[[Any], Any] | None = None) -> bytes:
    said = json.dumps(
        value,
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
        default=default,
    )
    return said.encode()


class _Json(Value[Any]):
    @override
    def encode(self, value: Any) -> bytes:
        return _to_json(value)

    @override
    def decode(self, data: bytes) -> Any:
        try:
            return json.loads(data.decode(), parse_constant=_no_number)
        except ValueError as error:
            raise DecodeError("not JSON") from error


class _Checked[T](Value[T]):
    """JSON that is checked to be of a type."""

    @abstractmethod
    def say(self, value: T) -> bytes:
        """``value`` as JSON, whether it is of the type or not."""

    @override
    def encode(self, value: T) -> bytes:
        said = self.say(value)
        try:
            self.decode(said)
        except DecodeError as error:
            raise ValueError(f"it would not read back: {error}") from error
        return said


class _Shaped[T](_Checked[T]):
    """A dataclass, or what is made of dataclasses, as JSON."""

    def __init__(self, kind: type[T]) -> None:
        self._read = reader(kind)

    @override
    def say(self, value: T) -> bytes:
        return _to_json(value, said_fields)

    @override
    def decode(self, data: bytes) -> T:
        return self._read(json_.decode(data))


class Model(Protocol):
    """What Pydantic's models are, which this package does not need for them."""

    @classmethod
    def model_validate_json(cls, json_data: bytes) -> Self: ...

    def model_dump_json(self, *, by_alias: bool) -> str: ...


class _Modelled[M: Model](_Checked[M]):
    """One of Pydantic's models as JSON."""

    def __init__(self, model: type[M]) -> None:
        self._model = model

    @override
    def say(self, value: M) -> bytes:
        return value.model_dump_json(by_alias=True).encode()

    @override
    def decode(self, data: bytes) -> M:
        try:
            return self._model.model_validate_json(data)
        except ValueError as error:
            # What it says holds the value, which may be secret.
            raise DecodeError(f"not a {self._model.__name__}") from error


def json_of(kind: Any) -> Value[Any]:
    """JSON that is checked to be a ``kind``."""
    if hasattr(kind, "model_validate_json"):
        return _Modelled(kind)
    return _Shaped(kind)


def _no_number(said: str) -> None:
    """``NaN`` and the infinities, which only Python takes for JSON."""
    raise ValueError(f"{said} is not JSON")


bytes_ = _Bytes()
text = _Text()
bool_ = _Bool()
json_ = _Json()

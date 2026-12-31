"""JSON values that are checked to be of a type."""

from __future__ import annotations

import datetime as dt
from dataclasses import dataclass, field

import pydantic
import pytest

from oleaph import t
from oleaph.errors import DecodeError


@dataclass
class Address:
    city: str
    from_: int | None = None


@dataclass
class User:
    name: str
    address: Address
    tags: list[str] = field(default_factory=list[str])
    friends: list[User] = field(default_factory=list["User"])
    visits: int = field(default=0, init=False)


def test_a_dataclass_reads_back() -> None:
    users = t.json(User).value
    bob = User("Bob", Address("東京", 1999), ["a"])
    alice = User("Alice", Address("Osaka"), friends=[bob])
    held = users.encode(alice)
    assert users.decode(held) == alice
    assert t.json.value.decode(held)["friends"][0] == {
        "name": "Bob",
        "address": {"city": "東京", "from": 1999},
        "tags": ["a"],
        "friends": [],
    }
    many = t.json(list[User]).value
    assert many.decode(many.encode([alice, bob])) == [alice, bob]


def test_a_field_with_a_default_may_be_missing() -> None:
    users = t.json(User).value
    held = b'{"name":"Alice","address":{"city":"Osaka"},"more":1}'
    assert users.decode(held) == User("Alice", Address("Osaka"))
    with pytest.raises(DecodeError, match="there is no address"):
        users.decode(b'{"name":"Alice"}')


def test_what_is_not_of_the_dataclass_is_neither_read_nor_written() -> None:
    users = t.json(User).value
    with pytest.raises(DecodeError, match="address: city: a int is not a str"):
        users.decode(b'{"name":"Alice","address":{"city":1}}')
    with pytest.raises(ValueError, match="would not read back: address: city"):
        users.encode(User("Alice", Address(1)))  # pyright: ignore[reportArgumentType]
    for no_json in (User, dt.datetime(2000, 1, 1)):
        with pytest.raises(TypeError, match="JSON cannot say"):
            users.encode(no_json)  # pyright: ignore[reportArgumentType]
    with pytest.raises(TypeError, match="nothing is read as"):
        t.json(set[int])


class Player(pydantic.BaseModel):
    name: str
    joined: dt.datetime = pydantic.Field(alias="joinedAt")
    score: float = 0


def test_a_model_of_pydantic_reads_back() -> None:
    players = t.json(Player).value
    held = b'{"name":"Alice","joinedAt":"2026-01-01T00:00:00Z"}'
    alice = players.decode(held)
    assert alice.joined == dt.datetime(2026, 1, 1, tzinfo=dt.UTC)
    assert players.decode(players.encode(alice)) == alice


def test_what_is_not_of_the_model_is_neither_read_nor_written() -> None:
    players = t.json(Player).value
    with pytest.raises(DecodeError, match=r"^not a Player$") as failed:
        players.decode(b'{"name":"Alice"}')
    assert isinstance(failed.value.__cause__, pydantic.ValidationError)
    alice = Player(name="Alice", joinedAt=dt.datetime(2026, 1, 1, tzinfo=dt.UTC))
    alice.score = float("inf")
    with pytest.raises(ValueError, match="would not read back"):
        players.encode(alice)

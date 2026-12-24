"""The layout of keys and values, against the bytes Rust and TypeScript lay.

`crates/access/data/tests/layout.json` and `crates/disk/graph/tests/layout.json`
give them.
"""

import json
from pathlib import Path
from typing import Any

import pytest

from oleaph import Malformed, Map, fixed, keys, values

CRATES = Path(__file__).parents[3]
LAYOUT = json.loads((CRATES / "access/data/tests/layout.json").read_text("utf-8"))
FIXED = json.loads((CRATES / "disk/graph/tests/layout.json").read_text("utf-8"))


def typed(entry: dict[str, Any]) -> tuple[keys.KeyPart[Any], Any]:
    """The key part an entry names, and its value as the part takes it."""
    kind, value = entry["kind"], entry["value"]
    if isinstance(kind, str):
        return getattr(keys, kind), said(kind, value)
    each = [
        typed({"kind": of, "value": one}) for of, one in zip(kind, value, strict=True)
    ]
    made: Any = keys.tuple
    return made(*[part for part, _ in each]), (*[one for _, one in each],)


def said(kind: str, value: Any) -> Any:
    if kind == "bytes":
        return bytes.fromhex(value)
    return value if kind in {"text", "bool"} else int(value)


@pytest.mark.parametrize("entry", LAYOUT["keys"])
def test_keys_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    part, value = typed(entry)
    data = part.encode(value)
    assert data.hex() == entry["hex"]
    assert part.decode(data) == value


@pytest.mark.parametrize("entry", LAYOUT["values"])
def test_values_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    kind: values.Value[Any] = getattr(values, entry["kind"])
    value = said(entry["kind"], entry["value"])
    assert kind.encode(value).hex() == entry["hex"]
    assert kind.decode(bytes.fromhex(entry["hex"])) == value


@pytest.mark.parametrize("entry", LAYOUT["maps"])
def test_maps_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    part, value = typed(entry["key"])
    said = entry["map"]
    if "named" in said:
        map = Map.named(said["named"], part, values.bytes)
    else:
        map = Map.whole(part, values.bytes)
    if "plot" in said:
        map = map.in_plot(*typed(said["plot"]))
    assert map.key(value).hex() == entry["hex"]
    assert map.read_key(bytes.fromhex(entry["hex"])) == value


@pytest.mark.parametrize("entry", LAYOUT["malformed"])
def test_what_is_no_key_is_malformed(entry: dict[str, Any]) -> None:
    part: keys.KeyPart[Any] = getattr(keys, entry["kind"])
    with pytest.raises(Malformed):
        part.decode(bytes.fromhex(entry["hex"]))


@pytest.mark.parametrize("entry", FIXED["values"])
def test_fixed_values_lie_as_a_graph_keeps_them(entry: dict[str, Any]) -> None:
    name, value = entry["type"], entry["value"]
    kind: fixed.Fixed[Any]
    held: Any
    if name.startswith("raw"):
        kind, held = fixed.bytes(int(name[3:])), bytes.fromhex(value)
    elif name == "bool":
        kind, held = fixed.bool, value == "true"
    else:
        kind = getattr(fixed, name)
        held = float(value) if name.startswith("f") else int(value)
    assert kind.encode(held).hex() == entry["edge"]
    assert kind.encode_sorted(held).hex() == entry["node"]
    assert kind.decode(bytes.fromhex(entry["edge"])) == held
    assert kind.decode_sorted(bytes.fromhex(entry["node"])) == held


def test_what_a_type_cannot_hold_is_refused() -> None:
    for wide in (-1, 256):
        with pytest.raises(OverflowError):
            keys.u8.encode(wide)
        with pytest.raises(OverflowError):
            fixed.u8.encode(wide)
    with pytest.raises(OverflowError):
        values.i64.encode(1 << 63)
    with pytest.raises(OverflowError):
        values.u64.encode(-1)
    with pytest.raises(ValueError, match="2 bytes are not 3"):
        fixed.bytes(3).encode(b"ab")
    with pytest.raises(ValueError, match="shorter"):
        keys.tuple(keys.u8, keys.u8).encode((1,))  # pyright: ignore[reportArgumentType]


def test_what_is_no_value_is_malformed() -> None:
    for spelled in (b" 1", b"+1", b"01", b"1_0", b"", b"-0", b"%d" % (1 << 63)):
        with pytest.raises(Malformed):
            values.i64.decode(spelled)
    for kind in (values.text, values.bool, fixed.bool):
        with pytest.raises(Malformed):
            kind.decode(b"\xff")
    with pytest.raises(Malformed):
        Map.named("a", keys.raw, values.bytes).read_key(b"b\x00\x01")


def test_bounds_cover_the_keys_between_them() -> None:
    scores = Map.named("s", keys.u8, values.i64)

    def covered(**bounds: Any) -> list[int]:
        span = scores.span(bounds)  # pyright: ignore[reportArgumentType]
        if span is None:
            return []
        end = span.end
        assert end is not None
        return [at for at in range(256) if span.start <= scores.key(at) < end]

    assert covered() == [*range(256)]
    assert covered(ge=3, lt=6) == [3, 4, 5]
    assert covered(gt=3, le=6) == [4, 5, 6]
    assert covered(ge=6, lt=6) == []
    assert covered(ge=7, le=6) == []
    with pytest.raises(TypeError, match="both ge and gt"):
        covered(ge=1, gt=1)
    whole = Map.whole(keys.raw, values.bytes)
    every = whole.span({})
    assert every is not None
    assert (every.start, every.end) == (b"", None)
    assert whole.span({"lt": b""}) is None

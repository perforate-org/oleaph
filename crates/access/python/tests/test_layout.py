"""The layout of keys and values, against the bytes Rust and TypeScript lay.

`crates/access/data/tests/layout.json` and `crates/disk/graph/tests/layout.json`
give them.
"""

import json
from pathlib import Path
from typing import Any

import pytest

from oleaph import DecodeError, Map, fixed, t

CRATES = Path(__file__).parents[3]
LAYOUT = json.loads((CRATES / "access/data/tests/layout.json").read_text("utf-8"))
FIXED = json.loads((CRATES / "disk/graph/tests/layout.json").read_text("utf-8"))


def named(kind: str) -> t.DataType[Any]:
    """The type an entry names."""
    return getattr(t, "node_id" if kind == "node" else kind)


def typed(entry: dict[str, Any]) -> tuple[t.KeyPartType[Any], Any]:
    """The type of key an entry names, and its value as the type takes it."""
    kind, value = entry["kind"], entry["value"]
    if isinstance(kind, str):
        return named(kind), said(kind, value)
    each = [
        typed({"kind": of, "value": one}) for of, one in zip(kind, value, strict=True)
    ]
    made: Any = t.tuple
    return made(*[part for part, _ in each]), (*[one for _, one in each],)


def said(kind: str, value: Any) -> Any:
    if kind == "bytes":
        return bytes.fromhex(value)
    return value if kind in {"text", "bool"} else int(value)


@pytest.mark.parametrize("entry", LAYOUT["keys"])
def test_keys_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    part, value = typed(entry)
    data = part.key.encode(value)
    assert data.hex() == entry["hex"]
    assert part.key.decode(data) == value


@pytest.mark.parametrize("entry", LAYOUT["values"])
def test_values_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    kind = named(entry["kind"]).value
    value = said(entry["kind"], entry["value"])
    assert kind.encode(value).hex() == entry["hex"]
    assert kind.decode(bytes.fromhex(entry["hex"])) == value


@pytest.mark.parametrize("entry", LAYOUT["maps"])
def test_maps_lie_as_the_layout_says(entry: dict[str, Any]) -> None:
    part, value = typed(entry["key"])
    said = entry["map"]
    if "named" in said:
        map = Map(said["named"], part, t.bytes)
    else:
        map = Map.whole(part, t.bytes)
    if "plot" in said:
        map = map.in_plot(*typed(said["plot"]))
    assert map.key(value).hex() == entry["hex"]
    assert map.read_key(bytes.fromhex(entry["hex"])) == value


@pytest.mark.parametrize("entry", LAYOUT["malformed"])
def test_what_is_no_key_is_malformed(entry: dict[str, Any]) -> None:
    part = named(entry["kind"]).key
    with pytest.raises(DecodeError):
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
            t.u8.key.encode(wide)
        with pytest.raises(OverflowError, match="is not from 0 to 255"):
            t.u8.value.encode(wide)
        with pytest.raises(OverflowError):
            fixed.u8.encode(wide)
    with pytest.raises(ValueError, match="2 bytes are not 3"):
        fixed.bytes(3).encode(b"ab")
    with pytest.raises(ValueError, match="shorter"):
        t.tuple(t.u8, t.u8).key.encode((1,))  # pyright: ignore[reportArgumentType]
    with pytest.raises(ValueError, match="JSON"):
        t.json.value.encode(float("nan"))


def test_what_is_no_value_does_not_read() -> None:
    for spelled in (b" 1", b"+1", b"01", b"1_0", b"", b"-0", b"%d" % (1 << 63)):
        with pytest.raises(DecodeError):
            t.i64.value.decode(spelled)
    for kind in (t.text.value, t.bool.value, fixed.bool, t.json.value):
        with pytest.raises(DecodeError):
            kind.decode(b"\xff")
    for said in (b"{", b"NaN"):
        with pytest.raises(DecodeError):
            t.json.value.decode(said)
    with pytest.raises(DecodeError):
        Map("a", t.raw, t.bytes).read_key(b"b\x00\x01")


def test_json_reads_back_and_is_text_alike_in_every_language() -> None:
    user = {"name": "\u540d", "tags": ["a", 1, None]}
    held = t.json.value.encode(user)
    assert held == '{"name":"\u540d","tags":["a",1,null]}'.encode()
    assert t.json.value.decode(held) == user


def covered[K](map: Map[K, Any], keys: list[K], **bounds: Any) -> list[K]:
    """Those of ``keys`` that ``bounds`` cover."""
    span = map.span(bounds)  # pyright: ignore[reportArgumentType]
    if span is None:
        return []
    start, end = span.start, span.end
    return [
        key
        for key in keys
        if start <= map.key(key) and (end is None or map.key(key) < end)
    ]


def test_bounds_cover_the_keys_between_them() -> None:
    scores = Map("s", t.u8, t.i64)
    every = [*range(256)]
    assert covered(scores, every) == every
    assert covered(scores, every, ge=3, lt=6) == [3, 4, 5]
    assert covered(scores, every, gt=3, le=6) == [4, 5, 6]
    assert covered(scores, every, ge=6, lt=6) == []
    assert covered(scores, every, ge=7, le=6) == []
    assert covered(scores, every, ge=254) == [254, 255]
    with pytest.raises(TypeError, match="both ge and gt"):
        covered(scores, every, ge=1, gt=1)
    with pytest.raises(TypeError, match="another bound"):
        covered(scores, every, prefix=1, lt=2)
    whole = Map.whole(t.raw, t.bytes)
    all_of_it = whole.span({})
    assert all_of_it is not None
    assert (all_of_it.start, all_of_it.end) == (b"", None)
    assert whole.span({"lt": b""}) is None


def test_a_prefix_covers_the_keys_that_start_with_it() -> None:
    scores = Map("s", t.tuple(t.text, t.u8, t.bool), t.i64)
    keys = [("a", 255, True), ("a", 255, False), ("ab", 0, True), ("b", 0, True)]
    assert covered(scores, keys, prefix=("a",)) == keys[:2]
    assert covered(scores, keys, prefix=("a", 255)) == keys[:2]
    assert covered(scores, keys, prefix=("a", 255, True)) == keys[:1]
    assert covered(scores, keys, prefix=()) == keys
    with pytest.raises(ValueError, match="longer"):
        scores.span({"prefix": ("a", 0, True, 1)})
    names = Map("n", t.text, t.i64)
    said = ["a", "a\0", "ab", "b", ""]
    assert covered(names, said, prefix="a") == ["a", "a\0", "ab"]
    assert covered(names, said, prefix="a\0") == ["a\0"]
    last = Map.whole(t.raw, t.bytes).span({"prefix": b"\x01\xff"})
    assert last is not None
    assert last.end == b"\x02"

"""Reads the few parts of a SCIP index (https://github.com/scip-code/scip) that a code graph needs.

Only the standard library: the wire format of Protocol Buffers is a list of
(field number, wire type, value), and an index is made of few messages.
"""

from collections import namedtuple

Occurrence = namedtuple("Occurrence", "start end symbol is_definition body")
Document = namedtuple("Document", "path occurrences kinds")


def _varint(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        if byte < 0x80:
            return value, at
        shift += 7


def _fields(data):
    """Each field of the message `data`: its number, and an int or bytes."""
    at, end = 0, len(data)
    while at < end:
        key, at = _varint(data, at)
        number, wire = key >> 3, key & 7
        if wire == 0:
            value, at = _varint(data, at)
        elif wire == 2:
            length, at = _varint(data, at)
            value = data[at : at + length]
            at += length
        elif wire in (1, 5):
            length = 8 if wire == 1 else 4
            value = data[at : at + length]
            at += length
        else:
            raise ValueError(f"wire type {wire}")
        yield number, value


def _span(packed):
    """A range as ((line, column), (line, column))."""
    numbers, at = [], 0
    while at < len(packed):
        value, at = _varint(packed, at)
        numbers.append(value)
    if len(numbers) == 3:
        line, first, last = numbers
        return (line, first), (line, last)
    return tuple(numbers[:2]), tuple(numbers[2:])


def _occurrence(data):
    span = body = None
    symbol, roles = "", 0
    for number, value in _fields(data):
        if number == 1:
            span = _span(value)
        elif number == 2:
            symbol = value.decode()
        elif number == 3:
            roles = value
        elif number == 7:
            body = _span(value)
    if span is None:
        raise ValueError("an occurrence without `range`: a newer form of SCIP")
    return Occurrence(*span, symbol, bool(roles & 1), body)


def _symbol(data):
    name, kind = "", 0
    for number, value in _fields(data):
        if number == 1:
            name = value.decode()
        elif number == 5:
            kind = value
    return name, kind


def documents(path):
    """The documents of the index at `path`."""
    with open(path, "rb") as file:
        index = file.read()
    for number, value in _fields(index):
        if number != 2:
            continue
        where, occurrences, kinds = "", [], {}
        for field, inner in _fields(value):
            if field == 1:
                where = inner.decode()
            elif field == 2:
                occurrences.append(_occurrence(inner))
            elif field == 3:
                name, kind = _symbol(inner)
                kinds[name] = kind
        yield Document(where, occurrences, kinds)

"""What goes wrong between a client and its cluster.

Every call that fails raises an :class:`OleaphError`, of the class here that
says how: ``except errors.Taken`` is an insert that found its key taken.
``oleaph-driver``'s ``Code`` lists the same.
"""

from typing import ClassVar


class OleaphError(Exception):
    """A call that failed. ``code`` says how, as every language spells it."""

    code: ClassVar[str]


class Invalid(OleaphError):
    """What was asked for makes no sense.

    An address or a name that does not read, a charter that leads nowhere, or
    a query that is not valid or not supported.
    """

    code = "invalid"


class Closed(OleaphError):
    """The client was closed."""

    code = "closed"


class Io(OleaphError):
    """A file could not be read or written, or no socket opened."""

    code = "io"


class Unanswered(OleaphError):
    """No node, or no leader of the shard, answered in time: nothing was written."""

    code = "unanswered"


class NoNamespace(OleaphError):
    """The cluster has no such namespace."""

    code = "no-namespace"


class Unanchored(OleaphError):
    """The namespace is Byzantine fault tolerant, and no charter given leads to it."""

    code = "unanchored"


class Taken(OleaphError):
    """An insert found its key taken, or a label its name or its number."""

    code = "taken"


class NotAnInteger(OleaphError):
    """A counter does not hold an integer."""

    code = "not-an-integer"


class Overflow(OleaphError):
    """A sum would not fit in 64 bits."""

    code = "overflow"


class OutOfBounds(OleaphError):
    """A sum would leave its bounds."""

    code = "out-of-bounds"


class Outdated(OleaphError):
    """What was read changed before the write came."""

    code = "outdated"


class Contended(OleaphError):
    """Other writes came first, every time it was tried."""

    code = "contended"


class Scattered(OleaphError):
    """The keys lie on several shards, and must lie on one."""

    code = "scattered"


class NoNode(OleaphError):
    """A node of the graph is not there."""

    code = "no-node"


class Mistyped(OleaphError):
    """A property, the edges of a label or a query's answer hold another type."""

    code = "mistyped"


class Full(OleaphError):
    """The part of the graph a node lies in, or the node, holds no more."""

    code = "full"


class Unsettled(OleaphError):
    """A shard forgot what it held at a snapshot's moment: a new one may do."""

    code = "unsettled"


class Faulted(OleaphError):
    """A query failed over the values it found, or came to too many rows."""

    code = "faulted"


class Uncertain(OleaphError):
    """The write may or may not have applied: read before writing it again."""

    code = "uncertain"


class Unheard(OleaphError):
    """The query's changes are made, and its answer was lost: do not run it again."""

    code = "unheard"


class Refused(OleaphError):
    """The shard refused, as it does a client that may not write."""

    code = "refused"


class Failed(OleaphError):
    """The shard failed, or answered what it should not."""

    code = "failed"


_BY_CODE = {kind.code: kind for kind in OleaphError.__subclasses__()}


def failure(code: str, message: str) -> OleaphError:
    """The error of kind ``code``: what the native side raises."""
    return _BY_CODE.get(code, Failed)(message)

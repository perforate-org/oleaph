"""What goes wrong between a client and its cluster.

Every call that fails raises an :class:`OleaphError`, of the class here that
says how: ``except errors.AlreadyExistsError`` is an insert that found its key
holding a value.
``oleaph-driver``'s ``Code`` lists the same.
"""

from typing import ClassVar


class DecodeError(ValueError):
    """What does not read as the type it is said to be of.

    The bytes of a key or a value of a map, or a value in the result of a query.
    """


class OleaphError(Exception):
    """A call that failed. ``code`` says how, as every language spells it."""

    code: ClassVar[str]


class InvalidArgumentError(OleaphError):
    """What was asked for makes no sense.

    An address or a name that does not read, a charter that leads nowhere, or
    a query that is not valid or not supported.
    """

    code = "invalid-argument"


class ClosedError(OleaphError):
    """The client was closed."""

    code = "closed"


class IoError(OleaphError):
    """A file could not be read or written, or no socket opened."""

    code = "io"


class UnavailableError(OleaphError):
    """No node, or no leader of the shard, answered in time: nothing was written."""

    code = "unavailable"


class IncompatibleReleaseError(OleaphError):
    """The client and the nodes are of releases that do not talk to one another."""

    code = "incompatible-release"


class UnauthenticatedError(OleaphError):
    """A node does not know the client's key, or holds another than was given for it."""

    code = "unauthenticated"


class SpaceNotFoundError(OleaphError):
    """The cluster has no such space."""

    code = "space-not-found"


class MissingCharterError(OleaphError):
    """The space is Byzantine fault tolerant, and no charter given leads to it."""

    code = "missing-charter"


class AlreadyExistsError(OleaphError):
    """An insert found its key taken, or what only one may have is another's.

    That is a value under a constraint that it is unique, or the name of an
    index.
    """

    code = "already-exists"


class NotAnIntegerError(OleaphError):
    """A counter does not hold an integer."""

    code = "not-an-integer"


class OutOfRangeError(OleaphError):
    """A sum would leave its bounds, or not fit in 64 bits."""

    code = "out-of-range"


class ConflictError(OleaphError):
    """Another write came first, every time it was tried."""

    code = "conflict"


class CrossShardError(OleaphError):
    """The keys lie on several shards, and must lie on one."""

    code = "cross-shard"


class NodeNotFoundError(OleaphError):
    """A node of the graph is not there."""

    code = "node-not-found"


class TypeMismatchError(OleaphError):
    """A property or the edges of a label hold values of another type."""

    code = "type-mismatch"


class ConstraintViolationError(OleaphError):
    """A row or an edge would not be as its table declares, or a table is still needed."""

    code = "constraint-violation"


class LimitExceededError(OleaphError):
    """The part of the graph a node lies in, the node, or the space is full."""

    code = "limit-exceeded"


class SnapshotExpiredError(OleaphError):
    """A shard forgot what it held at a snapshot's moment: a new one may do."""

    code = "snapshot-expired"


class QueryFailedError(OleaphError):
    """A query failed over the values it found, or came to too many rows."""

    code = "query-failed"


class UnknownResultError(OleaphError):
    """The write may or may not have applied: read before writing it again."""

    code = "unknown-result"


class ResultLostError(OleaphError):
    """The query's changes are made, and its answer was lost: do not run it again."""

    code = "result-lost"


class RejectedError(OleaphError):
    """The shard refused, as it does a client that may not write.

    So does a change that a user was not granted (``Space.for_user``).
    """

    code = "rejected"


class InternalError(OleaphError):
    """The shard failed, or answered what it should not."""

    code = "internal"


_BY_CODE = {kind.code: kind for kind in OleaphError.__subclasses__()}


def failure(code: str, message: str) -> OleaphError:
    """The error of kind ``code``: what the native side raises."""
    return _BY_CODE.get(code, InternalError)(message)

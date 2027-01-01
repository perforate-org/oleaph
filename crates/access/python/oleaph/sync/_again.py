# Made of ../_again.py by scripts/sync.py: change that one.
"""Work on what others may write to meanwhile, tried again when they did."""

from collections.abc import Callable

from oleaph.errors import ConflictError

from ._await import pause

_TRIES = 96
_FIRST_PAUSE = 0.001
_MOST_PAUSE = 0.1
"""How many times work is tried before it fails as ``ConflictError``, and the
pauses between, in seconds, doubled up to the most: as the Rust client's
``Direct::change``.
"""


class Outrun:
    """What an attempt answers when another write came first."""

    __slots__ = ("why",)

    def __init__(self, why: ConflictError) -> None:
        self.why = why


def retried[T](attempt: Callable[[], T | Outrun]) -> T:
    """What ``attempt`` answers, once no other write comes first."""
    rest = _FIRST_PAUSE
    came = attempt()
    for _ in range(_TRIES - 1):
        if not isinstance(came, Outrun):
            return came
        pause(rest)
        rest = min(rest * 2, _MOST_PAUSE)
        came = attempt()
    if isinstance(came, Outrun):
        raise came.why
    return came

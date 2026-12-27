"""Keys, and how their holders narrow them."""

import base64
import hashlib
import hmac
import json
from collections.abc import Sequence
from typing import Literal, Required, TypedDict, Unpack

type Right = Literal["search", "documents", "admin"]
"""What a key lets its holder do; `admin` is everything, on every index."""


class KeyTerms(TypedDict, total=False):
    """What a key is for."""

    name: str
    """What to know it by."""
    rights: Required[Sequence[Right]]
    indexes: Sequence[str]
    """Names, or how they begin with a `*` after it; every index unless given."""
    expires: int
    """When it ends, in seconds since 1970."""


class KeptKey(KeyTerms):
    """What the server tells of a key it has."""

    id: Required[str]


class MadeKey(KeptKey):
    """A key as it is told when it is made, and never again."""

    key: Required[str]


class KeyLimits(TypedDict, total=False):
    """What a narrowed key is limited to, beside what its key is."""

    indexes: Sequence[str]
    filter: str
    """What holds of every document it finds. Values go in with `literal`."""
    expires: int
    """When it ends, in seconds since 1970."""


_CONTEXT = b"oleaph 2026-12 search key\0"
"""What a secret's hash is taken after."""


def narrow_key(key: str, **limits: Unpack[KeyLimits]) -> str:
    """A key that searches no more than `limits` let it, made of `key` without
    asking the server. It is for a server of yours to hand to a page: give the
    page this one, never `key`.
    """
    rest, dot, proof = key.rpartition(".")
    if not dot:
        raise ValueError("this is no key of Oleaph Search")
    by = base64.urlsafe_b64decode(proof + "=" * (-len(proof) % 4))
    if "." not in rest:
        by = hashlib.sha256(_CONTEXT + by).digest()
    said = _base64(json.dumps(limits).encode())
    return f"{rest}.{said}.{_base64(hmac.digest(by, said.encode(), 'sha256'))}"


def _base64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()

"""A server of Oleaph Search and its indexes."""

from collections.abc import Iterable, Sequence
from http import HTTPStatus
from typing import Any, Literal, Unpack

from oleaph_search._key import KeptKey, KeyTerms, MadeKey
from oleaph_search._link import Answer, Link, SearchError
from oleaph_search._query import Asked, Document, IndexQuery, Results

type Kept = Literal["searchable", "stored"]
"""Whether searches find a change already. Both are kept: "stored" is found a
little later."""


class Index:
    """An index and its documents."""

    def __init__(self, link: Link, name: str) -> None:
        self._link = link
        self.name = name

    def search(self, q: str = "", **query: Unpack[Asked]) -> Results:
        """What the words `q` find; every document is found by none."""
        return self._ask("POST", "search", body={"q": q, **query}).body

    def put(self, documents: Iterable[Document]) -> Kept:
        """Puts `documents`, each in the place of the one that had its `id`:
        all of them or, if it raises, none.
        """
        return _kept(
            self._ask("POST", "documents", body=[dict(one) for one in documents])
        )

    def get(self, document_id: str | int) -> dict[str, Any] | None:
        """The document called `document_id`, if there is one."""
        try:
            return self._ask("GET", "documents", str(document_id)).body
        except SearchError as error:
            if error.status == HTTPStatus.NOT_FOUND:
                return None
            raise

    def delete(self, ids: Iterable[str | int]) -> Kept:
        """Removes the documents called `ids`, those of them that there are."""
        return _kept(self._ask("POST", "documents", "delete", body={"ids": list(ids)}))

    def drop(self) -> Kept:
        """Removes the index with all its documents."""
        return _kept(self._ask("DELETE"))

    def _ask(self, method: str, *path: str, body: object = None) -> Answer:
        return self._link.ask(method, "indexes", self.name, *path, body=body)


class Search:
    """A server of Oleaph Search. Threads may share it."""

    def __init__(
        self, url: str, *, key: str | None = None, timeout: float = 30
    ) -> None:
        self._link = Link(url, key, timeout)

    def index(self, name: str) -> Index:
        """The index called `name`; it is made when its first document is put."""
        return Index(self._link, name)

    def indexes(self) -> list[str]:
        """The names of the indexes there are."""
        return [
            index["name"] for index in self._link.ask("GET", "indexes").body["indexes"]
        ]

    def search(self, searches: Sequence[IndexQuery]) -> list[Results]:
        """What each of `searches` finds, asked all at once: 50 at most."""
        body = {"searches": list(searches)}
        return self._link.ask("POST", "search", body=body).body["results"]

    def make_key(self, **terms: Unpack[KeyTerms]) -> MadeKey:
        """Makes a key; its text is told this once."""
        return self._link.ask("POST", "keys", body=terms).body

    def keys(self) -> list[KeptKey]:
        """The keys there are, without their texts."""
        return self._link.ask("GET", "keys").body["keys"]

    def delete_key(self, key_id: str) -> None:
        """Ends a key, and all that were narrowed from it."""
        self._link.ask("DELETE", "keys", key_id)


def _kept(answer: Answer) -> Kept:
    return "stored" if answer.status == HTTPStatus.ACCEPTED else "searchable"

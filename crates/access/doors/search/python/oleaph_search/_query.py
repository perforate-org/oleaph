"""What a search asks and what it finds, as the server has them in JSON."""

from collections.abc import Mapping, Sequence
from typing import Any, NotRequired, TypedDict

type Document = Mapping[str, Any]
"""A document: a JSON object that names itself by its `id`."""

type Scalar = str | int | float | bool | None

type Shown = dict[str, str | list[str]]
"""Fields, by their path (`size.unit`), as HTML: escaped but for a `<mark>`
around each of the words. A list where the field has one."""


class Asked(TypedDict, total=False):
    """What a search asks beside its words; every part of it may be left out."""

    limit: int
    """The most documents to answer with: 20 unless given, and at most 100."""
    offset: int
    """How many documents to pass over first."""
    filter: str
    """A condition as after `WHERE` in SQL. Values from elsewhere go in with `literal`."""
    sort: Sequence[str]
    """Fields, each with `:asc` or `:desc`, to put the documents in order by
    instead of by how well they match."""
    facets: Sequence[str]
    """Fields to count the values of, among all there is to find."""
    facet_limit: int
    """The most values of each to tell, the commonest first: 100 unless given."""
    highlight: Sequence[str]
    """Fields to show with the words in them marked; `*` is every one with a text."""
    snippet: Sequence[str]
    """Fields to show an excerpt of, around the words."""
    snippet_length: int
    """The most characters of an excerpt: 160 unless given."""


class IndexQuery(Asked):
    """A search of the index it names."""

    index: str
    q: NotRequired[str]
    """The words. Every document is found by none."""


class Hit(TypedDict):
    """A document that was found."""

    id: str
    score: NotRequired[float]
    """How well it matches, beside the others of the same answer; none in another order."""
    text: str
    """The passage of it that matches best."""
    document: dict[str, Any]
    highlight: NotRequired[Shown]
    snippet: NotRequired[Shown]


class Count(TypedDict):
    """How many documents have a value."""

    value: Scalar
    count: int


class FacetCounts(TypedDict):
    """The values of a field among all that a search found."""

    values: list[Count]
    """The commonest first."""
    distinct: int
    """How many values there are."""
    min: NotRequired[float]
    """The least of the numbers."""
    max: NotRequired[float]
    """The greatest of the numbers."""


class Results(TypedDict):
    """What a search found."""

    hits: list[Hit]
    total: int
    """How many documents there are to find."""
    facets: NotRequired[dict[str, FacetCounts]]

"""Oleaph Search's client: documents go into indexes and are searched for.

>>> goods = Search("http://127.0.0.1:7700").index("goods")
>>> goods.put([{"id": 1, "name": "linen shirt", "price": 9800}])
>>> goods.search("shirt", filter="price < 10000")["hits"]
"""

from oleaph_search._client import Index, Kept, Search
from oleaph_search._filter import FilterValue, literal
from oleaph_search._key import KeptKey, KeyLimits, KeyTerms, MadeKey, Right, narrow_key
from oleaph_search._link import SearchError
from oleaph_search._query import (
    Asked,
    Count,
    Document,
    FacetCounts,
    Hit,
    IndexQuery,
    Results,
    Scalar,
    Shown,
)

__all__ = [
    "Asked",
    "Count",
    "Document",
    "FacetCounts",
    "FilterValue",
    "Hit",
    "Index",
    "IndexQuery",
    "Kept",
    "KeptKey",
    "KeyLimits",
    "KeyTerms",
    "MadeKey",
    "Results",
    "Right",
    "Scalar",
    "Search",
    "SearchError",
    "Shown",
    "literal",
    "narrow_key",
]

# oleaph-search

Oleaph Search's client for Python 3.12 or later. It has no dependencies.

```python
from oleaph_search import Search, literal

goods = Search("http://127.0.0.1:7700").index("goods")
goods.put([{"id": 1, "name": "linen shirt", "brand": "foo", "price": 9800}])

found = goods.search(
    "shirt",
    filter=f"price < 10000 AND brand IN {literal(['foo', "it's"])}",
    facets=["brand"],
    highlight=["name"],
)
found["total"], found["hits"][0]["document"]
```

- `put` and `delete` answer `"searchable"` once searches find the change.
- `literal` writes a value into a filter so that it is not read as a part of the condition.
- `Search.search` asks several searches at once, of any indexes.
- What the server refuses raises a `SearchError` with its `status`.
- Threads may share a `Search`; in `asyncio`, call it with `asyncio.to_thread`.

## Keys

`Search(url, key=…)` shows a server its key. A page needs a key that only searches, and can have
one of its reader's own, which your server makes without asking the search server:

```python
from oleaph_search import literal, narrow_key

key = admin.make_key(rights=["search"], indexes=["orders"])["key"]  # once
page = narrow_key(
    key, filter=f"customer = {literal(customer)}", expires=int(time.time()) + 3600
)
```

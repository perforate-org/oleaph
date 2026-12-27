# @oleaph/search

Oleaph Search's client for JavaScript, in Node 22.18 or later and in browsers. It has no
dependencies.

```ts
import { Search, filter } from "@oleaph/search";

type Good = { id: number; name: string; brand: string; price: number };

const goods = new Search("http://127.0.0.1:7700").index<Good>("goods");
await goods.put([{ id: 1, name: "linen shirt", brand: "foo", price: 9800 }]);

const { hits, total, facets } = await goods.search({
  q: "shirt",
  filter: filter`price < ${10000} AND brand IN ${["foo", "it's"]}`,
  facets: ["brand"],
  highlight: ["name"],
});
```

- `put` and `delete` answer `"searchable"` once searches find the change.
- `` filter`…` `` writes values into a filter so that none is read as a part of the condition.
- `Search.search` asks several searches at once, of any indexes.
- What the server refuses throws a `SearchError` with its `status`.

## Keys

`new Search(url, { key })` shows a server its key. A page needs a key that only searches, and can
have one of its reader's own, which your server makes without asking the search server:

```ts
import { filter, narrowKey } from "@oleaph/search";

const { key } = await admin.keys.make({ rights: ["search"], indexes: ["orders"] }); // once
const page = await narrowKey(key, {
  filter: filter`customer = ${customer}`,
  expires: Math.floor(Date.now() / 1000) + 3600,
});
```

## InstantSearch

The widgets of [InstantSearch](https://www.algolia.com/doc/guides/building-search-ui/what-is-instantsearch/js/)
for JavaScript, React and Vue work with Oleaph Search:

```ts
import instantsearch from "instantsearch.js";
import { instantSearchClient } from "@oleaph/search/instantsearch";

const search = instantsearch({
  indexName: "goods",
  searchClient: instantSearchClient("https://search.example.com", { key }),
});
```

- Facets need no declaration. For `sortBy`, name an index with an order: `goods:price:asc`, or
  `goods:price:asc,name:desc`.
- `filters` is a filter of Oleaph Search, as after `WHERE` in SQL.
- A list of facet values that can be searched looks through the 1,000 commonest.
- `hitsPerPage` is at most 100, and pages go as far as the first 10,000 documents.
- Searches by place, `tagFilters`, `distinct` and `facets: ["*"]` throw. Rules, personalization
  and analytics are Algolia's own and do nothing here.

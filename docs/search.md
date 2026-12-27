# Search

A namespace can index the text of its values and answer searches by words, in Japanese and English,
and by meaning. To search JSON documents without a database, run
[Oleaph Search on its own](search-engine.md).

```text
searchable default text           # index the namespace; `none` stops it
search default red apples         # the passages that match best
```

- `searchable <name> reranked` has a model read the best results again and order them, which each
  node needs `--reranker <sha256>=<path>` for. `judged` does so with a decision model, `--judge`.
- `--embedder <sha256>=<path>` gives a node the model that finds passages by meaning. Without it,
  search matches words alone.
- Each replica builds its own index from the data. The index is not part of consensus, so a new
  value is found a moment after it was written.
- Properties of the graph's nodes and edges are not searched.

## Over HTTP

```sh
oleaph run … --http 127.0.0.1:8080 --http-search default
curl 'http://127.0.0.1:8080/default/_search?q=red+apples'
```

`GET /<namespace>/_search?q=…` answers searches and `POST /<namespace>/_ask` questions. Both can
show any passage of the namespace to anyone who asks, so a node answers only for the namespaces
that a `--http-search` names, and `403` for others.

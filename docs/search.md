# Search

A space can index the text of its values and answer searches by words, in Japanese and English,
and by meaning. To search JSON documents without a database, run
[Oleaph Search on its own](search-engine.md).

```text
searchable default text           # index the space; `none` stops it
search default red apples         # the passages that match best
```

- `searchable <name> reranked` has a model read the best results again and order them, which each
  node needs `--reranker <sha256>=<path>` for. `judged` does so with a decision model, `--judge`.
- `--embedder <sha256>=<path>` gives a node the model that finds passages by meaning. Without it,
  search matches words alone.
- `--judge <sha256>=<path>` names a GGUF file, which llama.cpp's `llama-server` runs beside the node,
  or the program that `--judge-server` names.
- Each replica builds its own index from the data. The index is not part of consensus, so a new
  value is found a moment after it was written.
- Properties of the graph's nodes and edges are not searched here. Queries search
  [words in texts](queries.md#words-in-texts) of nodes, and
  [what is nearest](queries.md#what-is-nearest-to-something) to a vector or a text.

## Over HTTP

```sh
oleaph run … --http 127.0.0.1:8080 --http-search default
curl 'http://127.0.0.1:8080/default/_search?q=red+apples'
```

`GET /<space>/_search?q=…` answers searches and `POST /<space>/_ask` questions. `most=<n>` says how
many passages a search answers with, and `quality=fast`, `reranked` or `judged` how this one ranks,
whatever the space declares. Both can show any passage of the space to anyone who asks, so a node
answers only for the spaces that a `--http-search` names, and `403` for others.

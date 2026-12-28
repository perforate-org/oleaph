# AI assistants

`oleaph mcp` lets an AI assistant find and keep things in one space. It speaks the Model Context
Protocol (MCP) over standard input and output, so the assistant starts it as a program:

```json
{
  "mcpServers": {
    "oleaph": {
      "command": "oleaph",
      "args": ["mcp", "--dir", "/home/me/client", "--peer", "1=127.0.0.1:7001,<key>", "--space", "notes"]
    }
  }
}
```

It joins the cluster as any [client](cluster.md#clients) does. The nodes must allow the key of
`--dir` with `--client`. `--charter` takes the place of `--peer` for a [`bft` space](bft.md).

| Tool | What it does |
| --- | --- |
| `search` | finds the passages that best match a query |
| `ask` | answers a question with an app's procedure if one fits, or else with passages |
| `procedures` | lists the procedures of the space's [apps](apps.md) that only read |
| `call` | calls one of them |
| `get` | reads the value of a key |
| `remember` | keeps a note, with its source and tags, under a new key that starts with `note/` |

- Make the space [searchable](search.md) first: `searchable notes text` in the console.
- `remember` is the only tool that writes, and it never changes what is there.
- The assistant can read the whole space. Give it one that holds nothing it should not see.

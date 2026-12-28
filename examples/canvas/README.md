# Everyone paints one picture

Many people paint on one canvas and see each other's strokes at once. Four nodes keep the picture.
In the room beside it you stop a node, or have it lie, while everyone goes on painting, and see
that no stroke is lost.

## Try it

It takes [Rust](https://rustup.rs) and Node.js 24.7 or later. The first run builds the database,
which takes a while.

```sh
examples/canvas/start.sh
```

Then open <http://127.0.0.1:8100/>. `Ctrl+C` ends it. Ports 7101 to 7105, 8100
to 8105 and 9101 to 9105 must be free.

A crowd of 32 programs paints from the start, each with a key of its own, and waiting for its
stroke to be confirmed before the next. What you paint stays for 30 seconds before the crowd paints
over it.

## What you see

| What you do | What happens |
| --- | --- |
| Stop one node | The others go on. |
| Restore it | It catches up with the others, which takes some seconds. |
| Have one node lie | It tells of every stroke in black. The big picture shows none of it. |
| Stop two nodes, or the second while the first catches up | Painting pauses, as two of four could be cut off from two others that go on. It goes on once one is back. |

- **Painters**, the tab beside **Picture**, shows who painted each cell last. Point at a cell to
  see all that its painter holds.
- **Strokes / s** and **Confirm** are measured as the crowd paints. A stroke is confirmed
  once the committee decided it, and enough nodes said so.
- **Lost**: once a second, the whole picture is read, and every cell must hold the last stroke
  that was confirmed for it, by the painter who signed it, or a later one.
- **Lies** are strokes that a node told of in another color than the crowd asked for. Each node's
  small picture is what that node says. **Lies in the picture** are those the big one showed.
- **Unknown** are the strokes whose answer did not come. Those may be in the picture or not.

The four nodes, the crowd and your browser share one machine here, so the numbers say what this
machine does, not what four servers would.

## How it works

- [`app`](app/src/main.rs) is the whole app: about 250 lines of Rust, compiled to WebAssembly. The
  database runs it on each of the four nodes, which agree on the order of the strokes. It keeps the
  cells in a map and publishes each stroke to the browsers that listen.
- Each painter signs their strokes with a key of their own, ML-DSA-65, which stands against a
  quantum computer. Each of the four nodes checks every signature itself, so none can paint as
  somebody else. A browser keeps its key: whoever paints from it again is the same painter.
- [`cluster.ts`](cluster.ts) runs the four nodes, the *members* of a
  [Byzantine fault tolerant](../../docs/bft.md) space, and a fifth node that is no member. The
  fifth stands for your own: it serves the big picture, and shows only what two members say alike.
- To lie, a node runs a program that its operator altered on its disk. The database is the same: it
  is the other nodes that do not believe it. To stop, its process is killed at once, as by a power
  cut.
- [`crowd.ts`](crowd.ts) paints, and [`audit.ts`](audit.ts) checks.

Four nodes survive one that fails in any way, so the room has no more than one lie at a time.

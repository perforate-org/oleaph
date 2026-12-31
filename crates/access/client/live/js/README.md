# @oleaph/live

Shows a web page the answers of Oleaph Apps, GQL and SQL again whenever they
change. What can be followed, and what is promised of it, is in
[Live answers](../../../../../docs/live.md).

```ts
import { gql, live, sql } from "@oleaph/live";

const stop = live<Message[]>("/default/chat/rooms/7").subscribe(
  (messages) => draw(messages),
  (why) => console.warn(why.status, why.message),
);

gql("shop", "MATCH (i:Item) WHERE i.price < $most RETURN i.name", { most: 100 }).subscribe(list);
sql("shop", "SELECT name FROM item WHERE price < $1", [100]).subscribe(list);

stop();
```

- The answer is parsed when it is JSON, else it is a string, or a `Uint8Array`
  when it is no text. The second argument has its `status`, `headers` and
  `moment`.
- The second function is told why there is no answer to show, such as a `404`.
  The request is followed on, unless the server refuses to.
- All that a page follows goes over one WebSocket, and what two parts of a page
  both want is asked for once.
- Answers that change together are shown together.

## Is it up to date?

```ts
import { Connection } from "@oleaph/live";

const connection = new Connection();
connection.live("/default/chat/rooms/7").subscribe(draw);
connection.watch((status) => (banner.hidden = status === "current"));
```

The status is `connecting` until the first answers are there, `current` while
the server says that they stand, and `behind` while it does not: the connection
broke, or the server cannot tell. The connection is opened again by itself, and
only what changed meanwhile is shown.

`new Connection({ origin: "https://chat.example.com" })` follows another origin.
The server then takes no cookies.

## As somebody

With a `Signer` of [`@oleaph/signer`](../../../http/js/README.md), the app and the
database know who asks:

```ts
const connection = new Connection({ by: signer });
connection.live("/default/notes/mine").subscribe(draw);
```

Each request is signed again before its signature expires.

## In a component

`subscribe` returns what ends it, which is what effects ask for. In React:

```tsx
const [messages, setMessages] = useState<Message[]>([]);
useEffect(() => live<Message[]>(`/default/chat/rooms/${room}`).subscribe(setMessages), [room]);
```
